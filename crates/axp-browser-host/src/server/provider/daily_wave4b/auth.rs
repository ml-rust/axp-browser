//! Wave 4b `browser.auth.*` capability handlers (18 operations).

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_AUTH_AUTH_PROMPT_CANCEL, BROWSER_AUTH_AUTH_PROMPT_INSPECT,
    BROWSER_AUTH_AUTH_PROMPT_SUBMIT, BROWSER_AUTH_CLIENT_CERT_LIST,
    BROWSER_AUTH_CLIENT_CERT_SELECT, BROWSER_AUTH_CONTAINER_ASSIGN, BROWSER_AUTH_CONTAINER_CREATE,
    BROWSER_AUTH_CONTAINER_DELETE, BROWSER_AUTH_CONTAINER_LIST, BROWSER_AUTH_OAUTH_POPUP_CANCEL,
    BROWSER_AUTH_OAUTH_POPUP_FOCUS, BROWSER_AUTH_OAUTH_POPUP_INSPECT,
    BROWSER_AUTH_OAUTH_POPUP_LIST, BROWSER_AUTH_PASSKEY_CREATE, BROWSER_AUTH_PASSKEY_DELETE,
    BROWSER_AUTH_PASSKEY_LIST, BROWSER_AUTH_PASSKEY_RENAME, BROWSER_AUTH_SITE_SESSION_RESET,
};
use axp_browser_store::{ContainerRecord, PasskeyRecord, StoredSetting};
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str};
use crate::server::state::BrowserServerState;

const OAUTH_POPUPS_KEY: &str = "auth.oauth_popups";
const OAUTH_POPUP_FOCUSED_KEY: &str = "auth.oauth_popup_focused";
const CLIENT_CERTS_KEY: &str = "auth.client_certs";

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

fn required_str<'a>(params: &'a Value, key: &str) -> Result<&'a str, AxpError> {
    optional_str(params, key)?
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid_params(format!("parameter '{key}' is required")))
}

fn tab_id_param(params: &Value) -> Result<String, AxpError> {
    if let Some(s) = optional_str(params, "tab_id")? {
        return Ok(s.to_owned());
    }
    Ok("default".to_string())
}

fn load_setting<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    key: &str,
) -> Result<Option<Value>, AxpError> {
    let rec = state
        .daily_store()
        .store()
        .get_setting(key)
        .map_err(store_err)?;
    Ok(rec.map(|s| s.value))
}

fn save_setting<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    key: &str,
    value: Value,
    dry_run: bool,
) -> Result<(), AxpError> {
    if !dry_run {
        let setting = StoredSetting {
            key: key.to_owned(),
            value,
            category: "auth".to_owned(),
            updated_at_millis: now_ms(),
        };
        state
            .daily_store()
            .store()
            .set_setting(&setting)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(())
}

fn domain_from_origin(origin: &str) -> &str {
    let rest = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .unwrap_or(origin);
    let host_port = rest.split('/').next().unwrap_or(rest);
    host_port.split(':').next().unwrap_or(host_port)
}

/// Dispatch all 18 `browser.auth.*` capabilities.
pub(super) async fn dispatch_auth<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_auth_prompts_passkeys(state, name, params) {
        return Some(res);
    }
    dispatch_auth_containers_certs(state, name, params)
}

fn dispatch_auth_prompts_passkeys<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_AUTH_AUTH_PROMPT_INSPECT => Some(handle_auth_prompt_inspect(state, name, params)),
        BROWSER_AUTH_AUTH_PROMPT_SUBMIT => Some(handle_auth_prompt_submit(state, name, params)),
        BROWSER_AUTH_AUTH_PROMPT_CANCEL => Some(handle_auth_prompt_cancel(state, name, params)),
        BROWSER_AUTH_OAUTH_POPUP_LIST => Some(handle_oauth_popup_list(state, name)),
        BROWSER_AUTH_OAUTH_POPUP_INSPECT => Some(handle_oauth_popup_inspect(state, name, params)),
        BROWSER_AUTH_OAUTH_POPUP_FOCUS => Some(handle_oauth_popup_focus(state, name, params)),
        BROWSER_AUTH_OAUTH_POPUP_CANCEL => Some(handle_oauth_popup_cancel(state, name, params)),
        BROWSER_AUTH_PASSKEY_LIST => Some(handle_passkey_list(state, name, params)),
        BROWSER_AUTH_PASSKEY_CREATE => Some(handle_passkey_create(state, name, params)),
        BROWSER_AUTH_PASSKEY_DELETE => Some(handle_passkey_delete(state, name, params)),
        BROWSER_AUTH_PASSKEY_RENAME => Some(handle_passkey_rename(state, name, params)),
        _ => None,
    }
}

fn dispatch_auth_containers_certs<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_AUTH_CLIENT_CERT_LIST => Some(handle_client_cert_list(state, name, params)),
        BROWSER_AUTH_CLIENT_CERT_SELECT => Some(handle_client_cert_select(state, name, params)),
        BROWSER_AUTH_CONTAINER_CREATE => Some(handle_container_create(state, name, params)),
        BROWSER_AUTH_CONTAINER_LIST => Some(handle_container_list(state, name)),
        BROWSER_AUTH_CONTAINER_ASSIGN => Some(handle_container_assign(state, name, params)),
        BROWSER_AUTH_CONTAINER_DELETE => Some(handle_container_delete(state, name, params)),
        BROWSER_AUTH_SITE_SESSION_RESET => Some(handle_site_session_reset(state, name, params)),
        _ => None,
    }
}

fn handle_auth_prompt_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let prompt = load_setting(state, &format!("auth.prompt.{tab_id}"))?;
    let active = prompt
        .as_ref()
        .and_then(|v| v.get("active"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(json!({ "tab_id": tab_id, "active": active, "prompt": prompt }))
}

fn handle_auth_prompt_submit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let username = optional_str(params, "username")?.unwrap_or("");
    let _has_password = optional_str(params, "password")?.is_some();
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let record = json!({
        "active": false,
        "status": "submitted",
        "username": username,
        "updated_at_ms": now_ms(),
    });
    save_setting(state, &format!("auth.prompt.{tab_id}"), record, dry_run)?;
    Ok(json!({
        "tab_id": tab_id,
        "submitted": true,
        "username": username,
        "dry_run": dry_run,
    }))
}

fn handle_auth_prompt_cancel<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let record = json!({
        "active": false,
        "status": "cancelled",
        "updated_at_ms": now_ms(),
    });
    save_setting(state, &format!("auth.prompt.{tab_id}"), record, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "cancelled": true, "dry_run": dry_run }))
}

fn load_oauth_popups<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<Vec<Value>, AxpError> {
    Ok(load_setting(state, OAUTH_POPUPS_KEY)?
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default())
}

fn handle_oauth_popup_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let popups = load_oauth_popups(state)?;
    let count = popups.len();
    Ok(json!({ "popups": popups, "count": count }))
}

fn handle_oauth_popup_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let popup_id = required_str(params, "popup_id")?;
    let popups = load_oauth_popups(state)?;
    let popup = popups
        .into_iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some(popup_id));
    let found = popup.is_some();
    Ok(json!({ "popup_id": popup_id, "found": found, "popup": popup }))
}

fn handle_oauth_popup_focus<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let popup_id = required_str(params, "popup_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    save_setting(
        state,
        OAUTH_POPUP_FOCUSED_KEY,
        json!({ "popup_id": popup_id, "updated_at_ms": now_ms() }),
        dry_run,
    )?;
    Ok(json!({ "popup_id": popup_id, "focused": true, "dry_run": dry_run }))
}

fn handle_oauth_popup_cancel<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let popup_id = required_str(params, "popup_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut popups = load_oauth_popups(state)?;
    let before = popups.len();
    popups.retain(|p| p.get("id").and_then(Value::as_str) != Some(popup_id));
    let removed = popups.len() < before;
    if removed {
        save_setting(state, OAUTH_POPUPS_KEY, Value::Array(popups), dry_run)?;
    }
    Ok(json!({
        "popup_id": popup_id,
        "cancelled": true,
        "removed": removed,
        "dry_run": dry_run,
    }))
}

fn handle_passkey_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let rp_filter = optional_str(params, "rp_id")?;
    let mut passkeys = state
        .daily_store()
        .store()
        .list_passkeys()
        .map_err(store_err)?;
    if let Some(rp_id) = rp_filter {
        passkeys.retain(|p| p.rp_id == rp_id);
    }
    let count = passkeys.len();
    Ok(json!({ "passkeys": passkeys, "count": count }))
}

fn handle_passkey_create<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let rp_id = required_str(params, "rp_id")?;
    let user_name = required_str(params, "user_name")?;
    let label = optional_str(params, "label")?.unwrap_or(user_name);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let ts = now_ms();
    let id = optional_str(params, "id")?
        .map(str::to_owned)
        .unwrap_or_else(|| format!("pk-{ts}"));
    let rec = PasskeyRecord {
        id,
        rp_id: rp_id.to_owned(),
        user_name: user_name.to_owned(),
        label: label.to_owned(),
        created_at_ms: ts,
    };
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_passkey(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "passkey": rec, "created": true, "dry_run": dry_run }))
}

fn handle_passkey_delete<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let id = required_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let deleted = if dry_run {
        state
            .daily_store()
            .store()
            .get_passkey(id)
            .map_err(store_err)?
            .is_some()
    } else {
        let removed = state
            .daily_store()
            .store()
            .delete_passkey(id)
            .map_err(store_err)?;
        if removed {
            state.daily_store().bump_revision();
        }
        removed
    };
    Ok(json!({ "id": id, "deleted": deleted, "dry_run": dry_run }))
}

fn handle_passkey_rename<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let id = required_str(params, "id")?;
    let label = required_str(params, "label")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = state
        .daily_store()
        .store()
        .get_passkey(id)
        .map_err(store_err)?
        .ok_or_else(|| AxpError::ExecutionFailed {
            reason: format!("passkey not found: {id}"),
        })?;
    rec.label = label.to_owned();
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_passkey(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "passkey": rec, "renamed": true, "dry_run": dry_run }))
}

fn handle_client_cert_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let origin_filter = optional_str(params, "origin")?;
    let mut certs = load_setting(state, CLIENT_CERTS_KEY)?
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    if let Some(origin) = origin_filter {
        certs.retain(|c| c.get("origin").and_then(Value::as_str) == Some(origin));
    }
    let count = certs.len();
    Ok(json!({ "certs": certs, "count": count }))
}

fn handle_client_cert_select<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let origin = required_str(params, "origin")?;
    let cert_id = required_str(params, "cert_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let val = json!({
        "origin": origin,
        "cert_id": cert_id,
        "updated_at_ms": now_ms(),
    });
    save_setting(
        state,
        &format!("auth.client_cert_selected.{origin}"),
        val,
        dry_run,
    )?;
    Ok(json!({
        "origin": origin,
        "cert_id": cert_id,
        "selected": true,
        "dry_run": dry_run,
    }))
}

fn handle_container_create<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let display_name = required_str(params, "name")?;
    let color = optional_str(params, "color")?.unwrap_or("blue");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let ts = now_ms();
    let id = optional_str(params, "id")?
        .map(str::to_owned)
        .unwrap_or_else(|| format!("ctr-{ts}"));
    let rec = ContainerRecord {
        id,
        name: display_name.to_owned(),
        color: color.to_owned(),
        assigned_tabs: Vec::new(),
        created_at_ms: ts,
    };
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_container(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "container": rec, "created": true, "dry_run": dry_run }))
}

fn handle_container_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let containers = state
        .daily_store()
        .store()
        .list_containers()
        .map_err(store_err)?;
    let count = containers.len();
    Ok(json!({ "containers": containers, "count": count }))
}

fn handle_container_assign<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let container_id = required_str(params, "container_id")?;
    let tab_id = required_str(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = state
        .daily_store()
        .store()
        .get_container(container_id)
        .map_err(store_err)?
        .ok_or_else(|| AxpError::ExecutionFailed {
            reason: format!("container not found: {container_id}"),
        })?;
    if !rec.assigned_tabs.iter().any(|t| t == tab_id) {
        rec.assigned_tabs.push(tab_id.to_owned());
    }
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_container(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({
        "container_id": container_id,
        "tab_id": tab_id,
        "assigned": true,
        "assigned_tabs": rec.assigned_tabs,
        "dry_run": dry_run,
    }))
}

fn handle_container_delete<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let id = required_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let deleted = if dry_run {
        state
            .daily_store()
            .store()
            .get_container(id)
            .map_err(store_err)?
            .is_some()
    } else {
        let removed = state
            .daily_store()
            .store()
            .delete_container(id)
            .map_err(store_err)?;
        if removed {
            state.daily_store().bump_revision();
        }
        removed
    };
    Ok(json!({ "id": id, "deleted": deleted, "dry_run": dry_run }))
}

fn handle_site_session_reset<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let origin = required_str(params, "origin")?;
    let domain = optional_str(params, "domain")?.unwrap_or_else(|| domain_from_origin(origin));
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let cookies_cleared = if dry_run {
        state
            .daily_store()
            .store()
            .list_cookies()
            .map_err(store_err)?
            .iter()
            .filter(|c| c.domain == domain)
            .count() as u64
    } else {
        let cleared = state
            .daily_store()
            .store()
            .clear_cookies(Some(domain))
            .map_err(store_err)?;
        if cleared > 0 {
            state.daily_store().bump_revision();
        }
        cleared
    };
    Ok(json!({
        "origin": origin,
        "domain": domain,
        "cookies_cleared": cookies_cleared,
        "reset": true,
        "dry_run": dry_run,
    }))
}
