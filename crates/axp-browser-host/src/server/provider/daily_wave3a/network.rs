//! Network panel handlers for Wave 3a `browser.devtools.*` capabilities (10 ops).

use axp_browser_proto::{
    BROWSER_DEVTOOLS_NETWORK_BLOCK_URL, BROWSER_DEVTOOLS_NETWORK_CLEAR,
    BROWSER_DEVTOOLS_NETWORK_COPY_AS_CURL, BROWSER_DEVTOOLS_NETWORK_EXPORT_HAR,
    BROWSER_DEVTOOLS_NETWORK_INSPECT, BROWSER_DEVTOOLS_NETWORK_INTERCEPT_ENABLE,
    BROWSER_DEVTOOLS_NETWORK_LIST, BROWSER_DEVTOOLS_NETWORK_MOCK_RESPONSE,
    BROWSER_DEVTOOLS_NETWORK_REPLAY_REQUEST, BROWSER_DEVTOOLS_NETWORK_THROTTLE,
};
use axp_browser_store::DevToolsNetRuleRecord;
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use super::panel_console::{
    load_or_default_session, map_store_err, now_ms, require_tab_id, save_session,
};
use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, optional_u32, require_str};
use crate::server::state::BrowserServerState;

pub(super) async fn dispatch_network<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_DEVTOOLS_NETWORK_LIST => Some(handle_network_list(state, params)),
        BROWSER_DEVTOOLS_NETWORK_INSPECT => Some(handle_network_inspect(state, params)),
        BROWSER_DEVTOOLS_NETWORK_CLEAR => Some(handle_network_clear(state, params)),
        BROWSER_DEVTOOLS_NETWORK_THROTTLE => Some(handle_network_throttle(state, params)),
        BROWSER_DEVTOOLS_NETWORK_INTERCEPT_ENABLE => {
            Some(handle_network_intercept_enable(state, params))
        }
        BROWSER_DEVTOOLS_NETWORK_MOCK_RESPONSE => Some(handle_network_mock_response(state, params)),
        BROWSER_DEVTOOLS_NETWORK_BLOCK_URL => Some(handle_network_block_url(state, params)),
        BROWSER_DEVTOOLS_NETWORK_REPLAY_REQUEST => {
            Some(handle_network_replay_request(state, params))
        }
        BROWSER_DEVTOOLS_NETWORK_EXPORT_HAR => Some(handle_network_export_har(state, params)),
        BROWSER_DEVTOOLS_NETWORK_COPY_AS_CURL => Some(handle_network_copy_as_curl(state, params)),
        _ => None,
    }
}

pub(super) fn handle_network_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_NETWORK_LIST,
    )?;
    let tab_id = require_tab_id(params)?;
    let daily = state.daily_store();
    let session = load_or_default_session(daily, tab_id)?;
    let rules = daily
        .store()
        .list_devtools_net_rules(Some(tab_id))
        .map_err(map_store_err)?;
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "entries": session.network_entries,
        "count": session.network_entries.len(),
        "rules": rules,
    }))
}

pub(super) fn handle_network_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_NETWORK_INSPECT,
    )?;
    let tab_id = require_tab_id(params)?;
    let request_id = optional_str(params, "request_id")?;
    let daily = state.daily_store();
    let session = load_or_default_session(daily, tab_id)?;
    let entry = request_id
        .and_then(|id| {
            session
                .network_entries
                .iter()
                .find(|e| e.get("id").and_then(Value::as_str) == Some(id))
        })
        .or_else(|| session.network_entries.first())
        .cloned();
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "entry": entry,
    }))
}

pub(super) fn handle_network_clear<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_NETWORK_CLEAR,
    )?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut session = load_or_default_session(daily, tab_id)?;
    let cleared = session.network_entries.len();
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "cleared": cleared,
        }));
    }
    session.network_entries.clear();
    let revision = save_session(daily, &mut session)?;
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "cleared": cleared,
    }))
}

pub(super) fn handle_network_throttle<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_NETWORK_THROTTLE,
    )?;
    let tab_id = require_tab_id(params)?;
    let profile = optional_str(params, "profile")?.map(str::to_owned);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut session = load_or_default_session(daily, tab_id)?;
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "throttle_profile": profile,
        }));
    }
    session.throttle_profile = profile.clone();
    let revision = save_session(daily, &mut session)?;
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "throttle_profile": profile,
    }))
}

pub(super) fn handle_network_intercept_enable<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_NETWORK_INTERCEPT_ENABLE,
    )?;
    let tab_id = require_tab_id(params)?;
    let enabled = params
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut session = load_or_default_session(daily, tab_id)?;
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "intercept_enabled": enabled,
        }));
    }
    session.intercept_enabled = enabled;
    let revision = save_session(daily, &mut session)?;
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "intercept_enabled": enabled,
    }))
}

pub(super) fn handle_network_mock_response<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_NETWORK_MOCK_RESPONSE,
    )?;
    let tab_id = require_tab_id(params)?;
    let url_pattern = require_str(params, "url_pattern")?;
    let status_u32 = optional_u32(params, "status_code")?.unwrap_or(200);
    let status_code =
        u16::try_from(status_u32).map_err(|_| invalid_params("status_code must fit in u16"))?;
    let body = optional_str(params, "body")?.unwrap_or("");
    let headers = params.get("headers").cloned().unwrap_or_else(|| json!({}));
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let rule = DevToolsNetRuleRecord {
        id: format!("netrule-{}-{}", tab_id, now_ms()),
        tab_id,
        url_pattern: url_pattern.to_owned(),
        action: "mock".to_owned(),
        status_code,
        body: body.to_owned(),
        headers,
    };
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "rule": rule,
        }));
    }
    daily
        .store()
        .put_devtools_net_rule(&rule)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    Ok(json!({ "revision": revision, "rule": rule }))
}

pub(super) fn handle_network_block_url<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_NETWORK_BLOCK_URL,
    )?;
    let tab_id = require_tab_id(params)?;
    let url_pattern = require_str(params, "url_pattern")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let rule = DevToolsNetRuleRecord {
        id: format!("netrule-{}-{}", tab_id, now_ms()),
        tab_id,
        url_pattern: url_pattern.to_owned(),
        action: "block".to_owned(),
        status_code: 0,
        body: String::new(),
        headers: json!({}),
    };
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "rule": rule,
        }));
    }
    daily
        .store()
        .put_devtools_net_rule(&rule)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    Ok(json!({ "revision": revision, "rule": rule }))
}

pub(super) fn handle_network_replay_request<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_NETWORK_REPLAY_REQUEST,
    )?;
    let tab_id = require_tab_id(params)?;
    let request_id = optional_str(params, "request_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut session = load_or_default_session(daily, tab_id)?;
    let replayed = json!({
        "id": format!("replay-{}-{}", tab_id, now_ms()),
        "replayed_from": request_id,
        "timestamp_ms": now_ms(),
    });
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "request": replayed,
        }));
    }
    session.network_entries.push(replayed.clone());
    let revision = save_session(daily, &mut session)?;
    Ok(json!({ "revision": revision, "tab_id": tab_id, "request": replayed }))
}

pub(super) fn handle_network_export_har<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_NETWORK_EXPORT_HAR,
    )?;
    let tab_id = require_tab_id(params)?;
    let daily = state.daily_store();
    let session = load_or_default_session(daily, tab_id)?;
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "har": {
            "log": {
                "version": "1.2",
                "entries": session.network_entries,
            }
        }
    }))
}

pub(super) fn handle_network_copy_as_curl<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_NETWORK_COPY_AS_CURL,
    )?;
    let tab_id = require_tab_id(params)?;
    let request_id = optional_str(params, "request_id")?;
    let daily = state.daily_store();
    let session = load_or_default_session(daily, tab_id)?;
    let url = request_id
        .and_then(|id| {
            session
                .network_entries
                .iter()
                .find(|e| e.get("id").and_then(Value::as_str) == Some(id))
        })
        .or_else(|| session.network_entries.first())
        .and_then(|e| e.get("url").and_then(Value::as_str))
        .unwrap_or("https://example.invalid");
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "curl": format!("curl '{url}'"),
    }))
}
