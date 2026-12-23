//! Wave 3a devtools debugger capability handlers (12 ops).

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_CONDITIONAL, BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_REMOVE,
    BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_SET, BROWSER_DEVTOOLS_DEBUGGER_CALL_STACK,
    BROWSER_DEVTOOLS_DEBUGGER_ENABLE, BROWSER_DEVTOOLS_DEBUGGER_EVAL_IN_FRAME,
    BROWSER_DEVTOOLS_DEBUGGER_PAUSE, BROWSER_DEVTOOLS_DEBUGGER_RESUME,
    BROWSER_DEVTOOLS_DEBUGGER_SCOPES_INSPECT, BROWSER_DEVTOOLS_DEBUGGER_STEP_INTO,
    BROWSER_DEVTOOLS_DEBUGGER_STEP_OUT, BROWSER_DEVTOOLS_DEBUGGER_STEP_OVER,
};
use axp_browser_store::{BrowserStore, DevToolsBreakpointRecord, DevToolsSessionRecord};
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::schemas::invalid_params;
use crate::server::state::BrowserServerState;

fn map_store_err(err: impl std::fmt::Display) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

fn require_tab_id(params: &Value) -> Result<u64, AxpError> {
    params
        .get("tab_id")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid_params("missing or invalid required integer parameter 'tab_id'"))
}

fn is_dry_run(params: &Value) -> bool {
    params
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn load_or_default_session(
    store: &BrowserStore,
    tab_id: u64,
) -> Result<DevToolsSessionRecord, AxpError> {
    if let Some(existing) = store.get_devtools_session(tab_id).map_err(map_store_err)? {
        return Ok(existing);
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

fn require_str<'a>(params: &'a Value, key: &str) -> Result<&'a str, AxpError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            invalid_params(format!(
                "missing or invalid required string parameter '{key}'"
            ))
        })
}

fn require_u32(params: &Value, key: &str) -> Result<u32, AxpError> {
    params
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| {
            invalid_params(format!(
                "missing or invalid required integer parameter '{key}'"
            ))
        })
}

fn next_breakpoint_id(store: &BrowserStore, tab_id: u64) -> Result<String, AxpError> {
    let existing = store
        .list_devtools_breakpoints(Some(tab_id))
        .map_err(map_store_err)?;
    Ok(format!("bp-{tab_id}-{}", existing.len() + 1))
}

/// Dispatch Wave 3a debugger capability names.
pub(super) async fn dispatch_debugger<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    let res = match name {
        BROWSER_DEVTOOLS_DEBUGGER_ENABLE => handle_enable(state, params).await,
        BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_SET => handle_bp_set(state, params, false).await,
        BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_CONDITIONAL => {
            handle_bp_set(state, params, true).await
        }
        BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_REMOVE => handle_bp_remove(state, params).await,
        BROWSER_DEVTOOLS_DEBUGGER_PAUSE => handle_pause_state(state, params, true).await,
        BROWSER_DEVTOOLS_DEBUGGER_RESUME => handle_pause_state(state, params, false).await,
        BROWSER_DEVTOOLS_DEBUGGER_STEP_OVER => handle_step(state, params, "over").await,
        BROWSER_DEVTOOLS_DEBUGGER_STEP_INTO => handle_step(state, params, "into").await,
        BROWSER_DEVTOOLS_DEBUGGER_STEP_OUT => handle_step(state, params, "out").await,
        BROWSER_DEVTOOLS_DEBUGGER_CALL_STACK => handle_call_stack(state, params).await,
        BROWSER_DEVTOOLS_DEBUGGER_SCOPES_INSPECT => handle_scopes_inspect(state, params).await,
        BROWSER_DEVTOOLS_DEBUGGER_EVAL_IN_FRAME => handle_eval_in_frame(state, params).await,
        _ => return None,
    };
    Some(res)
}

pub(super) async fn handle_enable<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let dry_run = is_dry_run(params);
    let daily = state.daily_store();
    let store = daily.store();
    let mut session = load_or_default_session(store, tab_id)?;
    session.debugger_enabled = true;
    session.updated_at_ms = now_ms();
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "debugger_enabled": true,
        }));
    }
    store
        .put_devtools_session(&session)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "debugger_enabled": true,
        "session": session,
    }))
}

pub(super) async fn handle_bp_set<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    conditional: bool,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let url = require_str(params, "url")?.to_owned();
    let line = require_u32(params, "line")?;
    let column = params
        .get("column")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0);
    let condition = if conditional {
        Some(require_str(params, "condition")?.to_owned())
    } else {
        params
            .get("condition")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let dry_run = is_dry_run(params);
    let daily = state.daily_store();
    let store = daily.store();
    let id = next_breakpoint_id(store, tab_id)?;
    let bp = DevToolsBreakpointRecord {
        id,
        tab_id,
        url,
        line,
        column,
        condition,
        enabled: true,
    };
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "breakpoint": bp,
        }));
    }
    store.put_devtools_breakpoint(&bp).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    Ok(json!({
        "revision": revision,
        "breakpoint": bp,
    }))
}

pub(super) async fn handle_bp_remove<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let id = require_str(params, "id")?;
    let dry_run = is_dry_run(params);
    let daily = state.daily_store();
    let store = daily.store();
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "id": id,
            "removed": false,
        }));
    }
    let removed = store
        .delete_devtools_breakpoint(id)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "id": id,
        "removed": removed.is_some(),
        "breakpoint": removed,
    }))
}

pub(super) async fn handle_pause_state<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    paused: bool,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let dry_run = is_dry_run(params);
    let daily = state.daily_store();
    let store = daily.store();
    let mut session = load_or_default_session(store, tab_id)?;
    session.debugger_enabled = true;
    session.paused = paused;
    session.updated_at_ms = now_ms();
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "paused": paused,
        }));
    }
    store
        .put_devtools_session(&session)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "paused": paused,
    }))
}

pub(super) async fn handle_step<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    direction: &str,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let dry_run = is_dry_run(params);
    let daily = state.daily_store();
    let store = daily.store();
    let mut session = load_or_default_session(store, tab_id)?;
    session.debugger_enabled = true;
    session.paused = true;
    session.updated_at_ms = now_ms();
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "step": direction,
            "paused": true,
        }));
    }
    store
        .put_devtools_session(&session)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "step": direction,
        "paused": true,
    }))
}

pub(super) async fn handle_call_stack<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let daily = state.daily_store();
    let store = daily.store();
    let session = load_or_default_session(store, tab_id)?;
    let breakpoints = store
        .list_devtools_breakpoints(Some(tab_id))
        .map_err(map_store_err)?;
    let frames = if session.paused {
        vec![json!({
            "frame_id": "frame-0",
            "function_name": "(anonymous)",
            "url": "",
            "line": 0,
            "column": 0,
        })]
    } else {
        Vec::new()
    };
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "paused": session.paused,
        "frames": frames,
        "breakpoint_count": breakpoints.len(),
    }))
}

pub(super) async fn handle_scopes_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let frame_id = params
        .get("frame_id")
        .and_then(Value::as_str)
        .unwrap_or("frame-0");
    let daily = state.daily_store();
    let session = load_or_default_session(daily.store(), tab_id)?;
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "frame_id": frame_id,
        "paused": session.paused,
        "scopes": [],
    }))
}

pub(super) async fn handle_eval_in_frame<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let expression = require_str(params, "expression")?;
    let frame_id = params
        .get("frame_id")
        .and_then(Value::as_str)
        .unwrap_or("frame-0");
    let dry_run = is_dry_run(params);
    let daily = state.daily_store();
    let session = load_or_default_session(daily.store(), tab_id)?;
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "frame_id": frame_id,
            "expression": expression,
            "evaluated": false,
        }));
    }
    let revision = daily.bump_revision();
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "frame_id": frame_id,
        "expression": expression,
        "paused": session.paused,
        "result": Value::Null,
    }))
}
