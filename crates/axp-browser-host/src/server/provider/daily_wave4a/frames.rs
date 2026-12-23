//! Wave 4a `browser.frames.*` capability handlers (25 operations).

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_FRAMES_CHILD_WINDOW_CLOSE, BROWSER_FRAMES_CHILD_WINDOW_FOCUS,
    BROWSER_FRAMES_CHILD_WINDOW_INSPECT, BROWSER_FRAMES_CHILD_WINDOW_LIST,
    BROWSER_FRAMES_IFRAME_EVALUATE, BROWSER_FRAMES_IFRAME_FOCUS, BROWSER_FRAMES_IFRAME_INSPECT,
    BROWSER_FRAMES_IFRAME_LIST, BROWSER_FRAMES_POPUP_ALLOW_ORIGIN,
    BROWSER_FRAMES_POPUP_BLOCK_ORIGIN, BROWSER_FRAMES_POPUP_LIST_BLOCKED,
    BROWSER_FRAMES_POPUP_OPEN_BLOCKED, BROWSER_FRAMES_SERVICE_WORKER_BYPASS_FOR_NETWORK,
    BROWSER_FRAMES_SERVICE_WORKER_INSPECT, BROWSER_FRAMES_SERVICE_WORKER_LIST,
    BROWSER_FRAMES_SERVICE_WORKER_UNREGISTER, BROWSER_FRAMES_SERVICE_WORKER_UPDATE,
    BROWSER_FRAMES_SHADOW_DOM_EVALUATE, BROWSER_FRAMES_SHADOW_DOM_FOCUS,
    BROWSER_FRAMES_SHADOW_DOM_INSPECT, BROWSER_FRAMES_SHADOW_DOM_LIST,
    BROWSER_FRAMES_SSE_INSPECT_EVENTS, BROWSER_FRAMES_SSE_LIST,
    BROWSER_FRAMES_WEBSOCKET_INSPECT_FRAMES, BROWSER_FRAMES_WEBSOCKET_LIST,
};
use axp_browser_store::FramesStateRecord;
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::optional_str;
use crate::server::state::BrowserServerState;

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

fn tab_id_from(params: &Value) -> Result<String, AxpError> {
    if let Some(s) = optional_str(params, "tab_id")? {
        return Ok(s.to_owned());
    }
    if let Some(v) = params.get("tab_id").and_then(Value::as_u64) {
        return Ok(v.to_string());
    }
    Ok("default".to_string())
}

fn load_frames<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: &str,
) -> Result<FramesStateRecord, AxpError> {
    Ok(state
        .daily_store()
        .store()
        .get_frames_state(tab_id)
        .map_err(store_err)?
        .unwrap_or(FramesStateRecord {
            tab_id: tab_id.to_string(),
            active_iframe_id: None,
            active_shadow_root_id: None,
            allowed_popup_origins: Vec::new(),
            blocked_popup_origins: Vec::new(),
            bypass_service_worker: false,
            updated_at_ms: now_ms(),
        }))
}

fn save_frames<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    rec: &mut FramesStateRecord,
    dry_run: bool,
) -> Result<(), AxpError> {
    rec.updated_at_ms = now_ms();
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_frames_state(rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(())
}

/// Dispatch any `browser.frames.*` capability to its handler.
pub(super) async fn dispatch_frames<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_frames_dom(state, name, params).await {
        return Some(res);
    }
    dispatch_frames_workers(state, name, params).await
}

async fn dispatch_frames_dom<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    let res = match name {
        BROWSER_FRAMES_IFRAME_LIST => handle_iframe_list(state, name, params),
        BROWSER_FRAMES_IFRAME_FOCUS => handle_iframe_focus(state, name, params),
        BROWSER_FRAMES_IFRAME_INSPECT => handle_iframe_inspect(state, name, params),
        BROWSER_FRAMES_IFRAME_EVALUATE => handle_iframe_evaluate(state, name, params),
        BROWSER_FRAMES_SHADOW_DOM_LIST => handle_shadow_dom_list(state, name, params),
        BROWSER_FRAMES_SHADOW_DOM_FOCUS => handle_shadow_dom_focus(state, name, params),
        BROWSER_FRAMES_SHADOW_DOM_INSPECT => handle_shadow_dom_inspect(state, name, params),
        BROWSER_FRAMES_SHADOW_DOM_EVALUATE => handle_shadow_dom_evaluate(state, name, params),
        BROWSER_FRAMES_POPUP_LIST_BLOCKED => handle_popup_list_blocked(state, name, params),
        BROWSER_FRAMES_POPUP_ALLOW_ORIGIN => handle_popup_allow_origin(state, name, params),
        BROWSER_FRAMES_POPUP_BLOCK_ORIGIN => handle_popup_block_origin(state, name, params),
        BROWSER_FRAMES_POPUP_OPEN_BLOCKED => handle_popup_open_blocked(state, name, params),
        BROWSER_FRAMES_CHILD_WINDOW_LIST => handle_child_window_list(state, name, params),
        BROWSER_FRAMES_CHILD_WINDOW_INSPECT => handle_child_window_inspect(state, name, params),
        BROWSER_FRAMES_CHILD_WINDOW_FOCUS => handle_child_window_focus(state, name, params),
        BROWSER_FRAMES_CHILD_WINDOW_CLOSE => handle_child_window_close(state, name, params),
        _ => return None,
    };
    Some(res)
}

async fn dispatch_frames_workers<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    let res = match name {
        BROWSER_FRAMES_SERVICE_WORKER_LIST => handle_sw_list(state, name, params),
        BROWSER_FRAMES_SERVICE_WORKER_INSPECT => handle_sw_inspect(state, name, params),
        BROWSER_FRAMES_SERVICE_WORKER_UNREGISTER => handle_sw_unregister(state, name, params),
        BROWSER_FRAMES_SERVICE_WORKER_UPDATE => handle_sw_update(state, name, params),
        BROWSER_FRAMES_SERVICE_WORKER_BYPASS_FOR_NETWORK => handle_sw_bypass(state, name, params),
        BROWSER_FRAMES_WEBSOCKET_LIST => handle_ws_list(state, name, params),
        BROWSER_FRAMES_WEBSOCKET_INSPECT_FRAMES => handle_ws_inspect_frames(state, name, params),
        BROWSER_FRAMES_SSE_LIST => handle_sse_list(state, name, params),
        BROWSER_FRAMES_SSE_INSPECT_EVENTS => handle_sse_inspect_events(state, name, params),
        _ => return None,
    };
    Some(res)
}

fn handle_iframe_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let rec = load_frames(state, &tab_id)?;
    Ok(json!({
        "tab_id": tab_id,
        "active_iframe_id": rec.active_iframe_id,
        "iframes": [],
    }))
}

fn handle_iframe_focus<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let iframe_id = optional_str(params, "iframe_id")?.map(str::to_string);
    let mut rec = load_frames(state, &tab_id)?;
    rec.active_iframe_id = iframe_id.clone();
    save_frames(state, &mut rec, dry_run)?;
    Ok(json!({
        "tab_id": tab_id,
        "active_iframe_id": rec.active_iframe_id,
        "dry_run": dry_run,
    }))
}

fn handle_iframe_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let rec = load_frames(state, &tab_id)?;
    let iframe_id = optional_str(params, "iframe_id")?
        .map(str::to_string)
        .or(rec.active_iframe_id);
    Ok(json!({
        "tab_id": tab_id,
        "iframe_id": iframe_id,
        "url": "",
        "origin": "",
        "sandbox": [],
    }))
}

fn handle_iframe_evaluate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let iframe_id = optional_str(params, "iframe_id")?.map(str::to_string);
    let expression = optional_str(params, "expression")?
        .unwrap_or("")
        .to_string();
    Ok(json!({
        "tab_id": tab_id,
        "iframe_id": iframe_id,
        "expression": expression,
        "result": Value::Null,
        "dry_run": dry_run,
    }))
}

fn handle_shadow_dom_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let rec = load_frames(state, &tab_id)?;
    Ok(json!({
        "tab_id": tab_id,
        "active_shadow_root_id": rec.active_shadow_root_id,
        "shadow_roots": [],
    }))
}

fn handle_shadow_dom_focus<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let shadow_root_id = optional_str(params, "shadow_root_id")?.map(str::to_string);
    let mut rec = load_frames(state, &tab_id)?;
    rec.active_shadow_root_id = shadow_root_id;
    save_frames(state, &mut rec, dry_run)?;
    Ok(json!({
        "tab_id": tab_id,
        "active_shadow_root_id": rec.active_shadow_root_id,
        "dry_run": dry_run,
    }))
}

fn handle_shadow_dom_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let rec = load_frames(state, &tab_id)?;
    let shadow_root_id = optional_str(params, "shadow_root_id")?
        .map(str::to_string)
        .or(rec.active_shadow_root_id);
    Ok(json!({
        "tab_id": tab_id,
        "shadow_root_id": shadow_root_id,
        "mode": "open",
        "host": "",
    }))
}

fn handle_shadow_dom_evaluate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let shadow_root_id = optional_str(params, "shadow_root_id")?.map(str::to_string);
    let expression = optional_str(params, "expression")?
        .unwrap_or("")
        .to_string();
    Ok(json!({
        "tab_id": tab_id,
        "shadow_root_id": shadow_root_id,
        "expression": expression,
        "result": Value::Null,
        "dry_run": dry_run,
    }))
}

fn handle_popup_list_blocked<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let rec = load_frames(state, &tab_id)?;
    Ok(json!({
        "tab_id": tab_id,
        "blocked_popup_origins": rec.blocked_popup_origins,
        "allowed_popup_origins": rec.allowed_popup_origins,
        "blocked_popups": [],
    }))
}

fn handle_popup_allow_origin<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let origin = optional_str(params, "origin")?.unwrap_or("").to_string();
    let mut rec = load_frames(state, &tab_id)?;
    if !origin.is_empty() {
        rec.blocked_popup_origins.retain(|o| o != &origin);
        if !rec.allowed_popup_origins.contains(&origin) {
            rec.allowed_popup_origins.push(origin.clone());
        }
    }
    save_frames(state, &mut rec, dry_run)?;
    Ok(json!({
        "tab_id": tab_id,
        "origin": origin,
        "allowed_popup_origins": rec.allowed_popup_origins,
        "dry_run": dry_run,
    }))
}

fn handle_popup_block_origin<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let origin = optional_str(params, "origin")?.unwrap_or("").to_string();
    let mut rec = load_frames(state, &tab_id)?;
    if !origin.is_empty() {
        rec.allowed_popup_origins.retain(|o| o != &origin);
        if !rec.blocked_popup_origins.contains(&origin) {
            rec.blocked_popup_origins.push(origin.clone());
        }
    }
    save_frames(state, &mut rec, dry_run)?;
    Ok(json!({
        "tab_id": tab_id,
        "origin": origin,
        "blocked_popup_origins": rec.blocked_popup_origins,
        "dry_run": dry_run,
    }))
}

fn handle_popup_open_blocked<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let url = optional_str(params, "url")?.unwrap_or("").to_string();
    if !dry_run {
        let mut rec = load_frames(state, &tab_id)?;
        save_frames(state, &mut rec, dry_run)?;
    }
    Ok(json!({
        "tab_id": tab_id,
        "url": url,
        "opened": !dry_run,
        "dry_run": dry_run,
    }))
}

fn handle_child_window_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    Ok(json!({
        "tab_id": tab_id,
        "child_windows": [],
    }))
}

fn handle_child_window_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let window_id = optional_str(params, "window_id")?.unwrap_or("").to_string();
    Ok(json!({
        "tab_id": tab_id,
        "window_id": window_id,
        "url": "",
        "opener_tab_id": tab_id,
    }))
}

fn handle_child_window_focus<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let window_id = optional_str(params, "window_id")?.unwrap_or("").to_string();
    if !dry_run {
        let mut rec = load_frames(state, &tab_id)?;
        save_frames(state, &mut rec, dry_run)?;
    }
    Ok(json!({
        "tab_id": tab_id,
        "window_id": window_id,
        "focused": !dry_run,
        "dry_run": dry_run,
    }))
}

fn handle_child_window_close<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let window_id = optional_str(params, "window_id")?.unwrap_or("").to_string();
    if !dry_run {
        let mut rec = load_frames(state, &tab_id)?;
        save_frames(state, &mut rec, dry_run)?;
    }
    Ok(json!({
        "tab_id": tab_id,
        "window_id": window_id,
        "closed": !dry_run,
        "dry_run": dry_run,
    }))
}

fn handle_sw_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let rec = load_frames(state, &tab_id)?;
    Ok(json!({
        "tab_id": tab_id,
        "bypass_service_worker": rec.bypass_service_worker,
        "service_workers": [],
    }))
}

fn handle_sw_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let scope = optional_str(params, "scope")?.unwrap_or("").to_string();
    Ok(json!({
        "tab_id": tab_id,
        "scope": scope,
        "script_url": "",
        "state": "unknown",
    }))
}

fn handle_sw_unregister<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let scope = optional_str(params, "scope")?.unwrap_or("").to_string();
    if !dry_run {
        let mut rec = load_frames(state, &tab_id)?;
        save_frames(state, &mut rec, dry_run)?;
    }
    Ok(json!({
        "tab_id": tab_id,
        "scope": scope,
        "unregistered": !dry_run,
        "dry_run": dry_run,
    }))
}

fn handle_sw_update<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let scope = optional_str(params, "scope")?.unwrap_or("").to_string();
    if !dry_run {
        let mut rec = load_frames(state, &tab_id)?;
        save_frames(state, &mut rec, dry_run)?;
    }
    Ok(json!({
        "tab_id": tab_id,
        "scope": scope,
        "updated": !dry_run,
        "dry_run": dry_run,
    }))
}

fn handle_sw_bypass<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let enabled = optional_bool(params, "enabled")?.unwrap_or(true);
    let mut rec = load_frames(state, &tab_id)?;
    rec.bypass_service_worker = enabled;
    save_frames(state, &mut rec, dry_run)?;
    Ok(json!({
        "tab_id": tab_id,
        "bypass_service_worker": rec.bypass_service_worker,
        "dry_run": dry_run,
    }))
}

fn handle_ws_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    Ok(json!({
        "tab_id": tab_id,
        "websockets": [],
    }))
}

fn handle_ws_inspect_frames<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let connection_id = optional_str(params, "connection_id")?
        .unwrap_or("")
        .to_string();
    Ok(json!({
        "tab_id": tab_id,
        "connection_id": connection_id,
        "frames": [],
    }))
}

fn handle_sse_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    Ok(json!({
        "tab_id": tab_id,
        "streams": [],
    }))
}

fn handle_sse_inspect_events<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = tab_id_from(params)?;
    let stream_id = optional_str(params, "stream_id")?.unwrap_or("").to_string();
    Ok(json!({
        "tab_id": tab_id,
        "stream_id": stream_id,
        "events": [],
    }))
}
