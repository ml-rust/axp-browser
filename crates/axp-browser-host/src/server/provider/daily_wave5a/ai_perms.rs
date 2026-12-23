//! Wave 5a `browser.ai.*` (9) and `browser.permissions.*` (5) handlers.

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_AI_ACTIVITY_LOG_READ, BROWSER_AI_APPROVAL_QUEUE_LIST, BROWSER_AI_AUDIT_TRAIL_INSPECT,
    BROWSER_AI_COMPARE_TABS, BROWSER_AI_CONFIGURE_PROVIDERS, BROWSER_AI_EXPLAIN,
    BROWSER_AI_EXTRACT_STRUCTURED, BROWSER_AI_SUMMARIZE, BROWSER_AI_TRANSLATE,
    BROWSER_PERMISSIONS_GRANT, BROWSER_PERMISSIONS_INSPECT, BROWSER_PERMISSIONS_LIST,
    BROWSER_PERMISSIONS_RESET, BROWSER_PERMISSIONS_REVOKE,
};
use axp_browser_store::{SitePermissionRecord, StoredSetting};
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str};
use crate::server::state::BrowserServerState;

const KEY_AI_PROVIDERS: &str = "ai.providers";
const KEY_AI_ACTIVITY: &str = "ai.activity_log";
const KEY_AI_AUDIT: &str = "ai.audit_trail";
const KEY_AI_APPROVAL_QUEUE: &str = "ai.approval_queue";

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

fn perm_key(origin: &str, permission: &str) -> String {
    format!("{origin}|{permission}")
}

/// Dispatch Wave 5a `ai` and `permissions` capabilities.
pub(super) async fn dispatch_ai_perms<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_ai(state, name, params).await {
        return Some(res);
    }
    dispatch_permissions(state, name, params)
}

async fn dispatch_ai<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_AI_SUMMARIZE => Some(ai_tab_op(state, params, "summarize", name).await),
        BROWSER_AI_EXPLAIN => Some(ai_tab_op(state, params, "explain", name).await),
        BROWSER_AI_TRANSLATE => Some(ai_translate(state, params).await),
        BROWSER_AI_COMPARE_TABS => Some(ai_compare_tabs(state, params).await),
        BROWSER_AI_EXTRACT_STRUCTURED => Some(ai_extract_structured(state, params).await),
        BROWSER_AI_CONFIGURE_PROVIDERS => Some(ai_configure_providers(state, params)),
        BROWSER_AI_ACTIVITY_LOG_READ => {
            Some(ai_list_setting(state, KEY_AI_ACTIVITY, "entries", name))
        }
        BROWSER_AI_AUDIT_TRAIL_INSPECT => {
            Some(ai_list_setting(state, KEY_AI_AUDIT, "events", name))
        }
        BROWSER_AI_APPROVAL_QUEUE_LIST => {
            Some(ai_list_setting(state, KEY_AI_APPROVAL_QUEUE, "items", name))
        }
        _ => None,
    }
}

fn dispatch_permissions<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_PERMISSIONS_LIST => Some(perms_list(state, params)),
        BROWSER_PERMISSIONS_INSPECT => Some(perms_inspect(state, params)),
        BROWSER_PERMISSIONS_GRANT => Some(perms_grant(state, params)),
        BROWSER_PERMISSIONS_REVOKE => Some(perms_revoke(state, params)),
        BROWSER_PERMISSIONS_RESET => Some(perms_reset(state, params)),
        _ => None,
    }
}

async fn ai_tab_op<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    op: &str,
    cap: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = optional_u64(params, "tab_id")?;
    let tabs = state.list_snapshots();
    let target = match tab_id {
        Some(id) => tabs.into_iter().find(|t| t.tab_id == id),
        None => tabs.into_iter().next(),
    };
    let Some(tab) = target else {
        return Err(AxpError::ExecutionFailed {
            reason: "no matching open tab found".to_owned(),
        });
    };
    let text = optional_str(params, "text")?;
    Ok(json!({
        "op": op,
        "tab_id": tab.tab_id,
        "url": tab.url,
        "has_selection": text.is_some(),
        "status": "ready",
    }))
}

async fn ai_translate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_AI_TRANSLATE)?;
    let target_lang = optional_str(params, "target_language")?
        .ok_or_else(|| invalid_params("parameter 'target_language' is required"))?;
    let tab_id = optional_u64(params, "tab_id")?;
    let tabs = state.list_snapshots();
    let tab = match tab_id {
        Some(id) => tabs.into_iter().find(|t| t.tab_id == id),
        None => tabs.into_iter().next(),
    };
    let Some(tab) = tab else {
        return Err(AxpError::ExecutionFailed {
            reason: "no matching open tab found".to_owned(),
        });
    };
    Ok(json!({
        "tab_id": tab.tab_id,
        "url": tab.url,
        "target_language": target_lang,
        "status": "ready",
    }))
}

async fn ai_compare_tabs<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_AI_COMPARE_TABS)?;
    let tabs = state.list_snapshots();
    let req_ids: Option<Vec<u64>> = params
        .get("tab_ids")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_u64).collect());
    let selected: Vec<Value> = tabs
        .into_iter()
        .filter(|t| req_ids.as_ref().is_none_or(|ids| ids.contains(&t.tab_id)))
        .map(|t| json!({ "tab_id": t.tab_id, "url": t.url }))
        .collect();
    Ok(json!({ "tabs": selected, "count": selected.len(), "status": "ready" }))
}

async fn ai_extract_structured<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_AI_EXTRACT_STRUCTURED,
    )?;
    let tab_id = optional_u64(params, "tab_id")?;
    let schema = params.get("schema").cloned().unwrap_or_else(|| json!({}));
    let tabs = state.list_snapshots();
    let tab = match tab_id {
        Some(id) => tabs.into_iter().find(|t| t.tab_id == id),
        None => tabs.into_iter().next(),
    };
    let Some(tab) = tab else {
        return Err(AxpError::ExecutionFailed {
            reason: "no matching open tab found".to_owned(),
        });
    };
    Ok(json!({
        "tab_id": tab.tab_id,
        "url": tab.url,
        "schema": schema,
        "status": "ready",
    }))
}

fn ai_configure_providers<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_AI_CONFIGURE_PROVIDERS,
    )?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let providers = params
        .get("providers")
        .cloned()
        .ok_or_else(|| invalid_params("parameter 'providers' is required"))?;
    put_setting_val(state, KEY_AI_PROVIDERS, "ai", providers.clone(), dry_run)?;
    Ok(json!({ "providers": providers, "dry_run": dry_run }))
}

fn ai_list_setting<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    key: &str,
    field: &str,
    cap: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let list = get_setting_val(state, key)?.unwrap_or_else(|| json!([]));
    let count = list.as_array().map_or(0, Vec::len);
    Ok(json!({ field: list, "count": count }))
}

fn perms_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_PERMISSIONS_LIST)?;
    let origin = optional_str(params, "origin")?;
    let mut records = state
        .daily_store()
        .store()
        .list_site_permissions()
        .map_err(store_err)?;
    if let Some(orig) = &origin {
        records.retain(|r| r.origin == *orig);
    }
    Ok(json!({ "permissions": records, "count": records.len() }))
}

fn perms_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_PERMISSIONS_INSPECT,
    )?;
    let key = match (
        optional_str(params, "key")?,
        optional_str(params, "origin")?,
        optional_str(params, "permission")?,
    ) {
        (Some(k), _, _) => k.to_owned(),
        (None, Some(o), Some(p)) => perm_key(o, p),
        _ => {
            return Err(invalid_params(
                "provide 'key' or both 'origin' and 'permission'",
            ));
        }
    };
    let rec = state
        .daily_store()
        .store()
        .get_site_permission(&key)
        .map_err(store_err)?;
    Ok(json!({ "key": key, "permission": rec }))
}

fn perms_grant<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_PERMISSIONS_GRANT)?;
    let origin = optional_str(params, "origin")?
        .ok_or_else(|| invalid_params("parameter 'origin' is required"))?;
    let permission = optional_str(params, "permission")?
        .ok_or_else(|| invalid_params("parameter 'permission' is required"))?;
    let decision = optional_str(params, "decision")?.unwrap_or("allow");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let rec = SitePermissionRecord {
        key: perm_key(origin, permission),
        origin: origin.to_owned(),
        permission: permission.to_owned(),
        decision: decision.to_owned(),
        updated_at_ms: now_ms(),
    };
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_site_permission(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "permission": rec, "dry_run": dry_run }))
}

fn perms_revoke<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_PERMISSIONS_REVOKE,
    )?;
    let key = match (
        optional_str(params, "key")?,
        optional_str(params, "origin")?,
        optional_str(params, "permission")?,
    ) {
        (Some(k), _, _) => k.to_owned(),
        (None, Some(o), Some(p)) => perm_key(o, p),
        _ => {
            return Err(invalid_params(
                "provide 'key' or both 'origin' and 'permission'",
            ));
        }
    };
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let removed = if dry_run {
        state
            .daily_store()
            .store()
            .get_site_permission(&key)
            .map_err(store_err)?
            .is_some()
    } else {
        let deleted = state
            .daily_store()
            .store()
            .delete_site_permission(&key)
            .map_err(store_err)?;
        if deleted {
            state.daily_store().bump_revision();
        }
        deleted
    };
    Ok(json!({ "key": key, "removed": removed, "dry_run": dry_run }))
}

fn perms_reset<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_PERMISSIONS_RESET)?;
    let origin = optional_str(params, "origin")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let cleared = if dry_run {
        let all = state
            .daily_store()
            .store()
            .list_site_permissions()
            .map_err(store_err)?;
        u64::try_from(
            all.into_iter()
                .filter(|r| origin.as_ref().is_none_or(|o| r.origin == *o))
                .count(),
        )
        .unwrap_or(u64::MAX)
    } else {
        let count = state
            .daily_store()
            .store()
            .clear_site_permissions(origin)
            .map_err(store_err)?;
        if count > 0 {
            state.daily_store().bump_revision();
        }
        count
    };
    Ok(json!({ "origin": origin, "cleared": cleared, "dry_run": dry_run }))
}
