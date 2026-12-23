//! Wave 4b `browser.privacy.*` capability handlers (22 operations).

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_PRIVACY_CLEAR_BROWSING_DATA, BROWSER_PRIVACY_CONTENT_BLOCKER_RULES_EDIT,
    BROWSER_PRIVACY_CONTENT_BLOCKER_RULES_LIST, BROWSER_PRIVACY_CONTENT_BLOCKER_STATUS,
    BROWSER_PRIVACY_CONTENT_BLOCKER_TOGGLE_SITE, BROWSER_PRIVACY_COOKIES_CLEAR,
    BROWSER_PRIVACY_COOKIES_DELETE, BROWSER_PRIVACY_COOKIES_LIST, BROWSER_PRIVACY_COOKIES_WRITE,
    BROWSER_PRIVACY_DOH_CONFIGURE, BROWSER_PRIVACY_DOH_READ, BROWSER_PRIVACY_PROXY_CONFIGURE,
    BROWSER_PRIVACY_PROXY_READ, BROWSER_PRIVACY_REFERRER_POLICY_READ,
    BROWSER_PRIVACY_REFERRER_POLICY_SET, BROWSER_PRIVACY_SITE_DATA_CLEAR,
    BROWSER_PRIVACY_SITE_DATA_INSPECT, BROWSER_PRIVACY_THIRD_PARTY_COOKIE_EXCEPTIONS_MANAGE,
    BROWSER_PRIVACY_TLS_EXCEPTION_LIST, BROWSER_PRIVACY_TLS_EXCEPTION_REMOVE,
    BROWSER_PRIVACY_TRACKING_PROTECTION_READ, BROWSER_PRIVACY_TRACKING_PROTECTION_SET,
};
use axp_browser_store::{PrivacyConfigRecord, StoredCookieRecord};
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str};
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

fn optional_u64(params: &Value, key: &str) -> Result<Option<u64>, AxpError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| invalid_params(format!("parameter '{key}' must be an integer"))),
    }
}

fn optional_string_vec(params: &Value, key: &str) -> Result<Option<Vec<String>>, AxpError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item.as_str().ok_or_else(|| {
                    invalid_params(format!("parameter '{key}' items must be strings"))
                })?;
                out.push(s.to_owned());
            }
            Ok(Some(out))
        }
        Some(_) => Err(invalid_params(format!(
            "parameter '{key}' must be an array of strings"
        ))),
    }
}

fn load_config<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<PrivacyConfigRecord, AxpError> {
    Ok(state
        .daily_store()
        .store()
        .get_privacy_config()
        .map_err(store_err)?
        .unwrap_or_default())
}

fn save_config<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    rec: &mut PrivacyConfigRecord,
    dry_run: bool,
) -> Result<(), AxpError> {
    rec.updated_at_ms = now_ms();
    if dry_run {
        return Ok(());
    }
    state
        .daily_store()
        .store()
        .put_privacy_config(rec)
        .map_err(store_err)?;
    state.daily_store().bump_revision();
    Ok(())
}

/// Dispatch all 22 `browser.privacy.*` capabilities.
pub(super) async fn dispatch_privacy<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_privacy_cookies(state, name, params) {
        return Some(res);
    }
    dispatch_privacy_network(state, name, params)
}

fn dispatch_privacy_cookies<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_PRIVACY_COOKIES_LIST => Some(handle_cookies_list(state, name, params)),
        BROWSER_PRIVACY_COOKIES_WRITE => Some(handle_cookies_write(state, name, params)),
        BROWSER_PRIVACY_COOKIES_DELETE => Some(handle_cookies_delete(state, name, params)),
        BROWSER_PRIVACY_COOKIES_CLEAR => Some(handle_cookies_clear(state, name, params)),
        BROWSER_PRIVACY_CLEAR_BROWSING_DATA => {
            Some(handle_clear_browsing_data(state, name, params))
        }
        BROWSER_PRIVACY_TRACKING_PROTECTION_READ => {
            Some(handle_tracking_protection_read(state, name))
        }
        BROWSER_PRIVACY_TRACKING_PROTECTION_SET => {
            Some(handle_tracking_protection_set(state, name, params))
        }
        BROWSER_PRIVACY_SITE_DATA_INSPECT => Some(handle_site_data_inspect(state, name, params)),
        BROWSER_PRIVACY_SITE_DATA_CLEAR => Some(handle_site_data_clear(state, name, params)),
        _ => None,
    }
}

fn dispatch_privacy_network<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_PRIVACY_CONTENT_BLOCKER_STATUS => Some(handle_cb_status(state, name)),
        BROWSER_PRIVACY_CONTENT_BLOCKER_TOGGLE_SITE => {
            Some(handle_cb_toggle_site(state, name, params))
        }
        BROWSER_PRIVACY_CONTENT_BLOCKER_RULES_LIST => Some(handle_cb_rules_list(state, name)),
        BROWSER_PRIVACY_CONTENT_BLOCKER_RULES_EDIT => {
            Some(handle_cb_rules_edit(state, name, params))
        }
        BROWSER_PRIVACY_DOH_READ => Some(handle_doh_read(state, name)),
        BROWSER_PRIVACY_DOH_CONFIGURE => Some(handle_doh_configure(state, name, params)),
        BROWSER_PRIVACY_PROXY_READ => Some(handle_proxy_read(state, name)),
        BROWSER_PRIVACY_PROXY_CONFIGURE => Some(handle_proxy_configure(state, name, params)),
        BROWSER_PRIVACY_TLS_EXCEPTION_LIST => Some(handle_tls_exception_list(state, name)),
        BROWSER_PRIVACY_TLS_EXCEPTION_REMOVE => {
            Some(handle_tls_exception_remove(state, name, params))
        }
        BROWSER_PRIVACY_REFERRER_POLICY_READ => Some(handle_referrer_policy_read(state, name)),
        BROWSER_PRIVACY_REFERRER_POLICY_SET => {
            Some(handle_referrer_policy_set(state, name, params))
        }
        BROWSER_PRIVACY_THIRD_PARTY_COOKIE_EXCEPTIONS_MANAGE => {
            Some(handle_third_party_exceptions_manage(state, name, params))
        }
        _ => None,
    }
}

fn handle_cookies_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let domain = optional_str(params, "domain")?;
    let cookies: Vec<StoredCookieRecord> = state
        .daily_store()
        .store()
        .list_cookies()
        .map_err(store_err)?
        .into_iter()
        .filter(|c| domain.is_none_or(|d| c.domain == d))
        .collect();
    Ok(json!({ "cookies": cookies, "count": cookies.len() }))
}

fn handle_cookies_write<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let domain = optional_str(params, "domain")?
        .ok_or_else(|| invalid_params("parameter 'domain' is required"))?
        .to_owned();
    let cookie_name = optional_str(params, "name")?
        .ok_or_else(|| invalid_params("parameter 'name' is required"))?
        .to_owned();
    let value = optional_str(params, "value")?.unwrap_or("").to_owned();
    let path = optional_str(params, "path")?.unwrap_or("/").to_owned();
    let key = optional_str(params, "key")?
        .map_or_else(|| format!("{domain}:{path}:{cookie_name}"), str::to_owned);
    let rec = StoredCookieRecord {
        key,
        domain,
        name: cookie_name,
        value,
        path,
        secure: optional_bool(params, "secure")?.unwrap_or(false),
        http_only: optional_bool(params, "http_only")?.unwrap_or(false),
        same_site: optional_str(params, "same_site")?
            .unwrap_or("Lax")
            .to_owned(),
        expires_ms: optional_u64(params, "expires_ms")?,
    };
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_cookie(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "cookie": rec, "dry_run": dry_run }))
}

fn handle_cookies_delete<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let key = optional_str(params, "key")?
        .ok_or_else(|| invalid_params("parameter 'key' is required"))?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let removed = if dry_run {
        state
            .daily_store()
            .store()
            .list_cookies()
            .map_err(store_err)?
            .iter()
            .any(|c| c.key == key)
    } else {
        let deleted = state
            .daily_store()
            .store()
            .delete_cookie(key)
            .map_err(store_err)?;
        if deleted {
            state.daily_store().bump_revision();
        }
        deleted
    };
    Ok(json!({ "key": key, "removed": removed, "dry_run": dry_run }))
}

fn handle_cookies_clear<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let domain = optional_str(params, "domain")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let removed = if dry_run {
        state
            .daily_store()
            .store()
            .list_cookies()
            .map_err(store_err)?
            .iter()
            .filter(|c| domain.is_none_or(|d| c.domain == d))
            .count() as u64
    } else {
        let count = state
            .daily_store()
            .store()
            .clear_cookies(domain)
            .map_err(store_err)?;
        if count > 0 {
            state.daily_store().bump_revision();
        }
        count
    };
    Ok(json!({ "domain": domain, "removed": removed, "dry_run": dry_run }))
}

fn handle_clear_browsing_data<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let clear_cookies = optional_bool(params, "cookies")?.unwrap_or(true);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let cookies_removed = if !clear_cookies {
        0
    } else if dry_run {
        state
            .daily_store()
            .store()
            .list_cookies()
            .map_err(store_err)?
            .len() as u64
    } else {
        let count = state
            .daily_store()
            .store()
            .clear_cookies(None)
            .map_err(store_err)?;
        if count > 0 {
            state.daily_store().bump_revision();
        }
        count
    };
    Ok(json!({
        "cookies_removed": cookies_removed,
        "categories": optional_string_vec(params, "categories")?.unwrap_or_default(),
        "dry_run": dry_run,
    }))
}

fn handle_tracking_protection_read<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let rec = load_config(state)?;
    Ok(json!({
        "mode": rec.tracking_protection_mode,
        "updated_at_ms": rec.updated_at_ms,
    }))
}

fn handle_tracking_protection_set<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let mode = optional_str(params, "mode")?
        .ok_or_else(|| invalid_params("parameter 'mode' is required"))?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_config(state)?;
    rec.tracking_protection_mode = mode.to_owned();
    save_config(state, &mut rec, dry_run)?;
    Ok(json!({ "mode": rec.tracking_protection_mode, "dry_run": dry_run }))
}

fn handle_site_data_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let domain = optional_str(params, "domain")?;
    let cookies: Vec<StoredCookieRecord> = state
        .daily_store()
        .store()
        .list_cookies()
        .map_err(store_err)?
        .into_iter()
        .filter(|c| domain.is_none_or(|d| c.domain == d))
        .collect();
    let rec = load_config(state)?;
    Ok(json!({
        "domain": domain,
        "cookie_count": cookies.len(),
        "content_blocker_disabled": domain.is_some_and(|d| {
            rec.content_blocker_disabled_sites.iter().any(|s| s == d)
        }),
    }))
}

fn handle_site_data_clear<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    handle_cookies_clear(state, name, params)
}

fn handle_cb_status<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let rec = load_config(state)?;
    Ok(json!({
        "enabled": rec.content_blocker_enabled,
        "disabled_sites": rec.content_blocker_disabled_sites,
        "rule_count": rec.content_blocker_rules.len(),
    }))
}

fn handle_cb_toggle_site<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let site = optional_str(params, "site")?
        .ok_or_else(|| invalid_params("parameter 'site' is required"))?;
    let enabled = optional_bool(params, "enabled")?.unwrap_or(true);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_config(state)?;
    if enabled {
        rec.content_blocker_disabled_sites.retain(|s| s != site);
    } else if !rec.content_blocker_disabled_sites.iter().any(|s| s == site) {
        rec.content_blocker_disabled_sites.push(site.to_owned());
    }
    save_config(state, &mut rec, dry_run)?;
    Ok(json!({
        "site": site,
        "enabled": enabled,
        "disabled_sites": rec.content_blocker_disabled_sites,
        "dry_run": dry_run,
    }))
}

fn handle_cb_rules_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let rec = load_config(state)?;
    Ok(json!({
        "rules": rec.content_blocker_rules,
        "count": rec.content_blocker_rules.len(),
    }))
}

fn handle_cb_rules_edit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_config(state)?;
    if let Some(rules) = optional_string_vec(params, "rules")? {
        rec.content_blocker_rules = rules;
    } else if let Some(rule) = optional_str(params, "add")? {
        if !rec.content_blocker_rules.iter().any(|r| r == rule) {
            rec.content_blocker_rules.push(rule.to_owned());
        }
    } else if let Some(rule) = optional_str(params, "remove")? {
        rec.content_blocker_rules.retain(|r| r != rule);
    } else {
        return Err(invalid_params("provide one of 'rules', 'add', or 'remove'"));
    }
    save_config(state, &mut rec, dry_run)?;
    Ok(json!({ "rules": rec.content_blocker_rules, "dry_run": dry_run }))
}

fn handle_doh_read<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let rec = load_config(state)?;
    Ok(json!({
        "enabled": rec.doh_enabled,
        "provider": rec.doh_provider,
    }))
}

fn handle_doh_configure<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_config(state)?;
    if let Some(enabled) = optional_bool(params, "enabled")? {
        rec.doh_enabled = enabled;
    }
    if let Some(provider) = optional_str(params, "provider")? {
        rec.doh_provider = provider.to_owned();
    }
    save_config(state, &mut rec, dry_run)?;
    Ok(json!({
        "enabled": rec.doh_enabled,
        "provider": rec.doh_provider,
        "dry_run": dry_run,
    }))
}

fn handle_proxy_read<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let rec = load_config(state)?;
    Ok(json!({
        "mode": rec.proxy_mode,
        "url": rec.proxy_url,
        "bypass": rec.proxy_bypass,
    }))
}

fn handle_proxy_configure<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_config(state)?;
    if let Some(mode) = optional_str(params, "mode")? {
        rec.proxy_mode = mode.to_owned();
    }
    if let Some(url) = optional_str(params, "url")? {
        rec.proxy_url = url.to_owned();
    }
    if let Some(bypass) = optional_string_vec(params, "bypass")? {
        rec.proxy_bypass = bypass;
    }
    save_config(state, &mut rec, dry_run)?;
    Ok(json!({
        "mode": rec.proxy_mode,
        "url": rec.proxy_url,
        "bypass": rec.proxy_bypass,
        "dry_run": dry_run,
    }))
}

fn handle_tls_exception_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let rec = load_config(state)?;
    Ok(json!({
        "exceptions": rec.tls_exceptions,
        "count": rec.tls_exceptions.len(),
    }))
}

fn handle_tls_exception_remove<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let host = optional_str(params, "host")?
        .ok_or_else(|| invalid_params("parameter 'host' is required"))?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_config(state)?;
    let before = rec.tls_exceptions.len();
    rec.tls_exceptions.retain(|e| e != host);
    let removed = rec.tls_exceptions.len() != before;
    if removed {
        save_config(state, &mut rec, dry_run)?;
    }
    Ok(json!({
        "host": host,
        "removed": removed,
        "exceptions": rec.tls_exceptions,
        "dry_run": dry_run,
    }))
}

fn handle_referrer_policy_read<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let rec = load_config(state)?;
    Ok(json!({ "policy": rec.referrer_policy }))
}

fn handle_referrer_policy_set<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let policy = optional_str(params, "policy")?
        .ok_or_else(|| invalid_params("parameter 'policy' is required"))?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_config(state)?;
    rec.referrer_policy = policy.to_owned();
    save_config(state, &mut rec, dry_run)?;
    Ok(json!({ "policy": rec.referrer_policy, "dry_run": dry_run }))
}

fn handle_third_party_exceptions_manage<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let action = optional_str(params, "action")?.unwrap_or("list");
    let origin = optional_str(params, "origin")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_config(state)?;
    match action {
        "list" => {}
        "add" => {
            let o =
                origin.ok_or_else(|| invalid_params("parameter 'origin' is required for add"))?;
            if !rec.third_party_cookie_exceptions.iter().any(|x| x == o) {
                rec.third_party_cookie_exceptions.push(o.to_owned());
            }
            save_config(state, &mut rec, dry_run)?;
        }
        "remove" => {
            let o = origin
                .ok_or_else(|| invalid_params("parameter 'origin' is required for remove"))?;
            rec.third_party_cookie_exceptions.retain(|x| x != o);
            save_config(state, &mut rec, dry_run)?;
        }
        _ => {
            return Err(invalid_params(
                "parameter 'action' must be one of 'list', 'add', or 'remove'",
            ));
        }
    }
    Ok(json!({
        "action": action,
        "exceptions": rec.third_party_cookie_exceptions,
        "dry_run": dry_run,
    }))
}
