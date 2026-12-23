//! Wave 5a `browser.prompts.*` capability handlers (14 operations).

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_PROMPTS_INFOBAR_ACCEPT, BROWSER_PROMPTS_INFOBAR_DISMISS,
    BROWSER_PROMPTS_INFOBAR_INSPECT, BROWSER_PROMPTS_INFOBAR_LIST,
    BROWSER_PROMPTS_NOTIFICATION_CLICK, BROWSER_PROMPTS_NOTIFICATION_DISMISS,
    BROWSER_PROMPTS_NOTIFICATION_LIST, BROWSER_PROMPTS_NOTIFICATION_MUTE_ORIGIN,
    BROWSER_PROMPTS_PERMISSION_PROMPT_ALLOW, BROWSER_PROMPTS_PERMISSION_PROMPT_ALLOW_ONCE,
    BROWSER_PROMPTS_PERMISSION_PROMPT_DENY, BROWSER_PROMPTS_PERMISSION_PROMPT_DISMISS,
    BROWSER_PROMPTS_PERMISSION_PROMPT_INSPECT, BROWSER_PROMPTS_PERMISSION_PROMPT_LIST,
};
use axp_browser_store::{PromptItemRecord, SitePermissionRecord, StoredSetting};
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str};
use crate::server::state::BrowserServerState;

const MUTED_ORIGINS_KEY: &str = "prompts.muted_notification_origins";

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

fn required_str(params: &Value, key: &str) -> Result<String, AxpError> {
    optional_str(params, key)?
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| invalid_params(format!("missing required parameter '{key}'")))
}

fn load_muted_origins<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<Vec<String>, AxpError> {
    let Some(setting) = state
        .daily_store()
        .store()
        .get_setting(MUTED_ORIGINS_KEY)
        .map_err(store_err)?
    else {
        return Ok(Vec::new());
    };
    Ok(setting
        .value
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default())
}

fn save_muted_origins<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    origins: &[String],
) -> Result<(), AxpError> {
    let setting = StoredSetting {
        key: MUTED_ORIGINS_KEY.to_owned(),
        value: json!(origins),
        category: "prompts".to_owned(),
        updated_at_millis: now_ms(),
    };
    state
        .daily_store()
        .store()
        .set_setting(&setting)
        .map_err(store_err)
}

fn list_by_kind<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    kind: &str,
) -> Result<Vec<PromptItemRecord>, AxpError> {
    Ok(state
        .daily_store()
        .store()
        .list_prompt_items()
        .map_err(store_err)?
        .into_iter()
        .filter(|item| item.kind == kind)
        .collect())
}

fn get_by_kind<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    id: &str,
    kind: &str,
) -> Result<PromptItemRecord, AxpError> {
    let item = state
        .daily_store()
        .store()
        .get_prompt_item(id)
        .map_err(store_err)?
        .ok_or_else(|| invalid_params(format!("unknown {kind} prompt id '{id}'")))?;
    if item.kind != kind {
        return Err(invalid_params(format!(
            "prompt '{id}' is kind '{}', expected '{kind}'",
            item.kind
        )));
    }
    Ok(item)
}

/// Dispatch all 14 `browser.prompts.*` capabilities.
pub(super) async fn dispatch_prompts<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_perm_prompts(state, name, params) {
        return Some(res);
    }
    dispatch_notifs_infobars(state, name, params)
}

fn dispatch_perm_prompts<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_PROMPTS_PERMISSION_PROMPT_LIST => Some(handle_list(state, name, "permission")),
        BROWSER_PROMPTS_PERMISSION_PROMPT_INSPECT => {
            Some(handle_inspect(state, name, params, "permission"))
        }
        BROWSER_PROMPTS_PERMISSION_PROMPT_ALLOW => {
            Some(handle_perm_decide(state, name, params, "allow"))
        }
        BROWSER_PROMPTS_PERMISSION_PROMPT_ALLOW_ONCE => {
            Some(handle_perm_decide(state, name, params, "allow_once"))
        }
        BROWSER_PROMPTS_PERMISSION_PROMPT_DENY => {
            Some(handle_perm_decide(state, name, params, "deny"))
        }
        BROWSER_PROMPTS_PERMISSION_PROMPT_DISMISS => Some(handle_status_change(
            state,
            name,
            params,
            "permission",
            "dismissed",
        )),
        _ => None,
    }
}

fn dispatch_notifs_infobars<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_PROMPTS_NOTIFICATION_LIST => Some(handle_list(state, name, "notification")),
        BROWSER_PROMPTS_NOTIFICATION_CLICK => Some(handle_status_change(
            state,
            name,
            params,
            "notification",
            "clicked",
        )),
        BROWSER_PROMPTS_NOTIFICATION_DISMISS => Some(handle_status_change(
            state,
            name,
            params,
            "notification",
            "dismissed",
        )),
        BROWSER_PROMPTS_NOTIFICATION_MUTE_ORIGIN => Some(handle_mute_origin(state, name, params)),
        BROWSER_PROMPTS_INFOBAR_LIST => Some(handle_list(state, name, "infobar")),
        BROWSER_PROMPTS_INFOBAR_INSPECT => Some(handle_inspect(state, name, params, "infobar")),
        BROWSER_PROMPTS_INFOBAR_ACCEPT => Some(handle_status_change(
            state, name, params, "infobar", "accepted",
        )),
        BROWSER_PROMPTS_INFOBAR_DISMISS => Some(handle_status_change(
            state,
            name,
            params,
            "infobar",
            "dismissed",
        )),
        _ => None,
    }
}

fn handle_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    kind: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let items = list_by_kind(state, kind)?;
    Ok(json!({ "items": items, "kind": kind, "count": items.len() }))
}

fn handle_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
    kind: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let id = required_str(params, "id")?;
    let item = get_by_kind(state, &id, kind)?;
    Ok(json!({ "item": item }))
}

fn handle_perm_decide<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
    decision: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let id = required_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut item = get_by_kind(state, &id, "permission")?;
    let perm_name = optional_str(params, "permission")?
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if item.title.is_empty() {
                "generic".to_owned()
            } else {
                item.title.clone()
            }
        });
    let perm_key = format!("{}|{perm_name}", item.origin);
    let perm = SitePermissionRecord {
        key: perm_key,
        origin: item.origin.clone(),
        permission: perm_name,
        decision: decision.to_owned(),
        updated_at_ms: now_ms(),
    };
    let changed = item.status != decision;
    item.status = decision.to_owned();
    let applied = !dry_run && changed;
    if applied {
        let store = state.daily_store().store();
        store.put_prompt_item(&item).map_err(store_err)?;
        store.put_site_permission(&perm).map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({
        "applied": applied,
        "dry_run": dry_run,
        "decision": decision,
        "item": item,
        "permission": perm,
    }))
}

fn handle_status_change<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
    kind: &str,
    status: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let id = required_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut item = get_by_kind(state, &id, kind)?;
    let changed = item.status != status;
    item.status = status.to_owned();
    if changed && !dry_run {
        state
            .daily_store()
            .store()
            .put_prompt_item(&item)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({
        "updated": changed && !dry_run,
        "dry_run": dry_run,
        "status": status,
        "item": item,
    }))
}

fn handle_mute_origin<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let origin = required_str(params, "origin")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut origins = load_muted_origins(state)?;
    let already = origins.iter().any(|o| o.eq_ignore_ascii_case(&origin));
    if !already {
        origins.push(origin.clone());
        if !dry_run {
            save_muted_origins(state, &origins)?;
            state.daily_store().bump_revision();
        }
    }
    Ok(json!({
        "muted": !dry_run,
        "already_muted": already,
        "dry_run": dry_run,
        "origin": origin,
        "count": origins.len(),
    }))
}
