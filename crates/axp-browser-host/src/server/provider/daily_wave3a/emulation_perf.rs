//! Wave 3a devtools emulation, performance, memory, coverage, and a11y handlers (16 ops).

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_DEVTOOLS_A11Y_TAB_ORDER_INSPECT, BROWSER_DEVTOOLS_COVERAGE_CSS_JS_START,
    BROWSER_DEVTOOLS_COVERAGE_CSS_JS_STOP, BROWSER_DEVTOOLS_EMULATE_COLOR_SCHEME,
    BROWSER_DEVTOOLS_EMULATE_DEVICE, BROWSER_DEVTOOLS_EMULATE_GEOLOCATION,
    BROWSER_DEVTOOLS_EMULATE_LOCALE, BROWSER_DEVTOOLS_EMULATE_REDUCED_MOTION,
    BROWSER_DEVTOOLS_EMULATE_TIMEZONE, BROWSER_DEVTOOLS_EMULATE_USER_AGENT,
    BROWSER_DEVTOOLS_EMULATE_VIEWPORT_DPR, BROWSER_DEVTOOLS_MEMORY_COLLECT_GARBAGE,
    BROWSER_DEVTOOLS_MEMORY_HEAP_SNAPSHOT, BROWSER_DEVTOOLS_PERFORMANCE_EXPORT,
    BROWSER_DEVTOOLS_PERFORMANCE_START, BROWSER_DEVTOOLS_PERFORMANCE_STOP,
};
use axp_browser_store::{BrowserStore, DevToolsSessionRecord};
use axp_core::Error as AxpError;
use serde_json::{Map, Value, json};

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

fn require_f64(params: &Value, key: &str) -> Result<f64, AxpError> {
    params.get(key).and_then(Value::as_f64).ok_or_else(|| {
        invalid_params(format!(
            "missing or invalid required number parameter '{key}'"
        ))
    })
}

fn set_emulation_field(session: &mut DevToolsSessionRecord, key: &str, value: Value) {
    if !session.emulation.is_object() {
        session.emulation = Value::Object(Map::new());
    }
    if let Some(obj) = session.emulation.as_object_mut() {
        obj.insert(key.to_owned(), value);
    }
    session.updated_at_ms = now_ms();
}

/// Dispatch Wave 3a emulation, performance, memory, coverage, and a11y capability names.
pub(super) async fn dispatch_emulation_perf<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_emulation(state, name, params).await {
        return Some(res);
    }
    dispatch_perf_mem(state, name, params).await
}

async fn dispatch_emulation<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    let res = match name {
        BROWSER_DEVTOOLS_EMULATE_DEVICE => {
            handle_emulate_str(state, params, "device", "device").await
        }
        BROWSER_DEVTOOLS_EMULATE_VIEWPORT_DPR => handle_emulate_viewport(state, params).await,
        BROWSER_DEVTOOLS_EMULATE_USER_AGENT => {
            handle_emulate_str(state, params, "user_agent", "user_agent").await
        }
        BROWSER_DEVTOOLS_EMULATE_GEOLOCATION => handle_emulate_geolocation(state, params).await,
        BROWSER_DEVTOOLS_EMULATE_TIMEZONE => {
            handle_emulate_str(state, params, "timezone", "timezone").await
        }
        BROWSER_DEVTOOLS_EMULATE_LOCALE => {
            handle_emulate_str(state, params, "locale", "locale").await
        }
        BROWSER_DEVTOOLS_EMULATE_COLOR_SCHEME => {
            handle_emulate_str(state, params, "scheme", "color_scheme").await
        }
        BROWSER_DEVTOOLS_EMULATE_REDUCED_MOTION => {
            handle_emulate_str(state, params, "preference", "reduced_motion").await
        }
        _ => return None,
    };
    Some(res)
}

async fn dispatch_perf_mem<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    let res = match name {
        BROWSER_DEVTOOLS_PERFORMANCE_START => handle_perf_toggle(state, params, true).await,
        BROWSER_DEVTOOLS_PERFORMANCE_STOP => handle_perf_toggle(state, params, false).await,
        BROWSER_DEVTOOLS_PERFORMANCE_EXPORT => handle_perf_export(state, params).await,
        BROWSER_DEVTOOLS_MEMORY_HEAP_SNAPSHOT => handle_heap_snapshot(state, params).await,
        BROWSER_DEVTOOLS_MEMORY_COLLECT_GARBAGE => handle_collect_gc(state, params).await,
        BROWSER_DEVTOOLS_COVERAGE_CSS_JS_START => handle_coverage_toggle(state, params, true).await,
        BROWSER_DEVTOOLS_COVERAGE_CSS_JS_STOP => handle_coverage_toggle(state, params, false).await,
        BROWSER_DEVTOOLS_A11Y_TAB_ORDER_INSPECT => handle_a11y_tab_order(state, params).await,
        _ => return None,
    };
    Some(res)
}

pub(super) async fn handle_emulate_str<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    param_key: &str,
    emulation_key: &str,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let value = require_str(params, param_key)?;
    let dry_run = is_dry_run(params);
    let daily = state.daily_store();
    let store = daily.store();
    let mut session = load_or_default_session(store, tab_id)?;
    set_emulation_field(&mut session, emulation_key, json!(value));
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "emulation": session.emulation,
        }));
    }
    store
        .put_devtools_session(&session)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "emulation": session.emulation,
    }))
}

pub(super) async fn handle_emulate_viewport<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let width = require_f64(params, "width")?;
    let height = require_f64(params, "height")?;
    let dpr = params.get("dpr").and_then(Value::as_f64).unwrap_or(1.0);
    let dry_run = is_dry_run(params);
    let daily = state.daily_store();
    let store = daily.store();
    let mut session = load_or_default_session(store, tab_id)?;
    set_emulation_field(
        &mut session,
        "viewport",
        json!({ "width": width, "height": height, "dpr": dpr }),
    );
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "emulation": session.emulation,
        }));
    }
    store
        .put_devtools_session(&session)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "emulation": session.emulation,
    }))
}

pub(super) async fn handle_emulate_geolocation<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let latitude = require_f64(params, "latitude")?;
    let longitude = require_f64(params, "longitude")?;
    let accuracy = params
        .get("accuracy")
        .and_then(Value::as_f64)
        .unwrap_or(10.0);
    let dry_run = is_dry_run(params);
    let daily = state.daily_store();
    let store = daily.store();
    let mut session = load_or_default_session(store, tab_id)?;
    set_emulation_field(
        &mut session,
        "geolocation",
        json!({ "latitude": latitude, "longitude": longitude, "accuracy": accuracy }),
    );
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "emulation": session.emulation,
        }));
    }
    store
        .put_devtools_session(&session)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "emulation": session.emulation,
    }))
}

pub(super) async fn handle_perf_toggle<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    active: bool,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let dry_run = is_dry_run(params);
    let daily = state.daily_store();
    let store = daily.store();
    let mut session = load_or_default_session(store, tab_id)?;
    session.perf_recording = active;
    session.updated_at_ms = now_ms();
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "perf_recording": active,
        }));
    }
    store
        .put_devtools_session(&session)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "perf_recording": active,
    }))
}

pub(super) async fn handle_perf_export<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let path = params.get("path").and_then(Value::as_str);
    let daily = state.daily_store();
    let session = load_or_default_session(daily.store(), tab_id)?;
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "perf_recording": session.perf_recording,
        "path": path,
        "trace_events": [],
    }))
}

pub(super) async fn handle_heap_snapshot<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let dry_run = is_dry_run(params);
    let daily = state.daily_store();
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "node_count": 0,
        }));
    }
    let revision = daily.bump_revision();
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "captured_at_ms": now_ms(),
        "node_count": 0,
        "total_size_bytes": 0,
    }))
}

pub(super) async fn handle_collect_gc<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let dry_run = is_dry_run(params);
    let daily = state.daily_store();
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "collected": false,
        }));
    }
    let revision = daily.bump_revision();
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "collected": true,
    }))
}

pub(super) async fn handle_coverage_toggle<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    active: bool,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let dry_run = is_dry_run(params);
    let daily = state.daily_store();
    let store = daily.store();
    let mut session = load_or_default_session(store, tab_id)?;
    session.coverage_active = active;
    session.updated_at_ms = now_ms();
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "coverage_active": active,
        }));
    }
    store
        .put_devtools_session(&session)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "coverage_active": active,
        "entries": [],
    }))
}

pub(super) async fn handle_a11y_tab_order<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    let tab_id = require_tab_id(params)?;
    let daily = state.daily_store();
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "focusable_elements": [],
    }))
}
