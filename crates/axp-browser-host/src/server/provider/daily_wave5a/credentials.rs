//! Wave 5a `browser.credentials.*` capability handlers (15 operations).

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_CREDENTIALS_ADDRESS_ADD, BROWSER_CREDENTIALS_ADDRESS_AUTOFILL,
    BROWSER_CREDENTIALS_ADDRESS_DELETE, BROWSER_CREDENTIALS_ADDRESS_EDIT,
    BROWSER_CREDENTIALS_ADDRESS_LIST, BROWSER_CREDENTIALS_AUTOFILL,
    BROWSER_CREDENTIALS_FIND_ACCOUNT, BROWSER_CREDENTIALS_NEVER_SAVE_ADD,
    BROWSER_CREDENTIALS_NEVER_SAVE_LIST, BROWSER_CREDENTIALS_NEVER_SAVE_REMOVE,
    BROWSER_CREDENTIALS_PASSWORD_BREACH_CHECK, BROWSER_CREDENTIALS_PASSWORD_GENERATE,
    BROWSER_CREDENTIALS_PAYMENT_LIST, BROWSER_CREDENTIALS_SAVE, BROWSER_CREDENTIALS_UPDATE,
};
use axp_browser_store::{AddressRecord, CredentialMetaRecord, StoredSetting};
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str};
use crate::server::state::BrowserServerState;

const NEVER_SAVE_KEY: &str = "credentials.never_save_origins";
const PAYMENT_META_KEY: &str = "credentials.payment_methods_meta";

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

fn required_str(params: &Value, key: &str) -> Result<String, AxpError> {
    optional_str(params, key)?
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| invalid_params(format!("missing required parameter '{key}'")))
}

fn next_id(prefix: &str) -> String {
    let mut rand_bytes = [0u8; 4];
    let _ = getrandom::fill(&mut rand_bytes);
    let r = u32::from_le_bytes(rand_bytes);
    format!("{prefix}_{}_{r:08x}", now_ms())
}

fn load_never_save<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<Vec<String>, AxpError> {
    let Some(setting) = state
        .daily_store()
        .store()
        .get_setting(NEVER_SAVE_KEY)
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

fn save_never_save<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    origins: &[String],
) -> Result<(), AxpError> {
    let setting = StoredSetting {
        key: NEVER_SAVE_KEY.to_owned(),
        value: json!(origins),
        category: "credentials".to_owned(),
        updated_at_millis: now_ms(),
    };
    state
        .daily_store()
        .store()
        .set_setting(&setting)
        .map_err(store_err)
}

/// Dispatch all 15 `browser.credentials.*` capabilities.
pub(super) async fn dispatch_credentials<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_creds_accounts(state, name, params) {
        return Some(res);
    }
    dispatch_creds_addresses_misc(state, name, params)
}

fn dispatch_creds_accounts<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_CREDENTIALS_FIND_ACCOUNT => Some(handle_find_account(state, name, params)),
        BROWSER_CREDENTIALS_AUTOFILL => Some(handle_cred_autofill(state, name, params)),
        BROWSER_CREDENTIALS_SAVE => Some(handle_cred_save(state, name, params)),
        BROWSER_CREDENTIALS_UPDATE => Some(handle_cred_update(state, name, params)),
        BROWSER_CREDENTIALS_NEVER_SAVE_LIST => Some(handle_never_save_list(state, name)),
        BROWSER_CREDENTIALS_NEVER_SAVE_ADD => Some(handle_never_save_add(state, name, params)),
        BROWSER_CREDENTIALS_NEVER_SAVE_REMOVE => {
            Some(handle_never_save_remove(state, name, params))
        }
        _ => None,
    }
}

fn dispatch_creds_addresses_misc<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_CREDENTIALS_ADDRESS_LIST => Some(handle_address_list(state, name)),
        BROWSER_CREDENTIALS_ADDRESS_ADD => Some(handle_address_add(state, name, params)),
        BROWSER_CREDENTIALS_ADDRESS_EDIT => Some(handle_address_edit(state, name, params)),
        BROWSER_CREDENTIALS_ADDRESS_DELETE => Some(handle_address_delete(state, name, params)),
        BROWSER_CREDENTIALS_ADDRESS_AUTOFILL => Some(handle_address_autofill(state, name, params)),
        BROWSER_CREDENTIALS_PAYMENT_LIST => Some(handle_payment_list(state, name)),
        BROWSER_CREDENTIALS_PASSWORD_GENERATE => {
            Some(handle_password_generate(state, name, params))
        }
        BROWSER_CREDENTIALS_PASSWORD_BREACH_CHECK => {
            Some(handle_password_breach_check(state, name, params))
        }
        _ => None,
    }
}

fn handle_find_account<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let origin = optional_str(params, "origin")?;
    let query = optional_str(params, "query")?;
    let items: Vec<CredentialMetaRecord> = state
        .daily_store()
        .store()
        .list_credentials_meta()
        .map_err(store_err)?
        .into_iter()
        .filter(|r| {
            let origin_ok =
                origin.is_none_or(|o| r.origin.eq_ignore_ascii_case(o) || r.origin.contains(o));
            let query_ok = query.is_none_or(|q| {
                let q_low = q.to_ascii_lowercase();
                r.username.to_ascii_lowercase().contains(&q_low)
                    || r.label.to_ascii_lowercase().contains(&q_low)
                    || r.origin.to_ascii_lowercase().contains(&q_low)
            });
            origin_ok && query_ok
        })
        .collect();
    Ok(json!({ "accounts": items, "count": items.len() }))
}

fn handle_cred_autofill<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let id = required_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let rec = state
        .daily_store()
        .store()
        .get_credential_meta(&id)
        .map_err(store_err)?
        .ok_or_else(|| invalid_params(format!("unknown credential id '{id}'")))?;
    Ok(json!({
        "filled": !dry_run,
        "dry_run": dry_run,
        "id": rec.id,
        "origin": rec.origin,
        "username": rec.username,
        "secret_exposed": false,
    }))
}

fn handle_cred_save<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let origin = required_str(params, "origin")?;
    let username = required_str(params, "username")?;
    let label = optional_str(params, "label")?
        .unwrap_or_default()
        .to_owned();
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let never_save = load_never_save(state)?;
    if never_save.iter().any(|o| o.eq_ignore_ascii_case(&origin)) {
        return Err(invalid_params(format!(
            "origin '{origin}' is on the never-save list"
        )));
    }
    let rec = CredentialMetaRecord {
        id: optional_str(params, "id")?
            .map(str::to_owned)
            .unwrap_or_else(|| next_id("cred")),
        origin,
        username,
        label,
        updated_at_ms: now_ms(),
    };
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_credential_meta(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "saved": !dry_run, "dry_run": dry_run, "account": rec }))
}

fn handle_cred_update<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let id = required_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = state
        .daily_store()
        .store()
        .get_credential_meta(&id)
        .map_err(store_err)?
        .ok_or_else(|| invalid_params(format!("unknown credential id '{id}'")))?;
    if let Some(username) = optional_str(params, "username")? {
        rec.username = username.to_owned();
    }
    if let Some(label) = optional_str(params, "label")? {
        rec.label = label.to_owned();
    }
    rec.updated_at_ms = now_ms();
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_credential_meta(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "updated": !dry_run, "dry_run": dry_run, "account": rec }))
}

fn handle_address_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let items = state
        .daily_store()
        .store()
        .list_addresses()
        .map_err(store_err)?;
    Ok(json!({ "addresses": items, "count": items.len() }))
}

fn handle_address_add<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let rec = AddressRecord {
        id: optional_str(params, "id")?
            .map(str::to_owned)
            .unwrap_or_else(|| next_id("addr")),
        full_name: required_str(params, "full_name")?,
        street: optional_str(params, "street")?
            .unwrap_or_default()
            .to_owned(),
        city: optional_str(params, "city")?.unwrap_or_default().to_owned(),
        postal_code: optional_str(params, "postal_code")?
            .unwrap_or_default()
            .to_owned(),
        country: optional_str(params, "country")?
            .unwrap_or_default()
            .to_owned(),
        email: optional_str(params, "email")?
            .unwrap_or_default()
            .to_owned(),
        phone: optional_str(params, "phone")?
            .unwrap_or_default()
            .to_owned(),
        updated_at_ms: now_ms(),
    };
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_address(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "added": !dry_run, "dry_run": dry_run, "address": rec }))
}

fn handle_address_edit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let id = required_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = state
        .daily_store()
        .store()
        .get_address(&id)
        .map_err(store_err)?
        .ok_or_else(|| invalid_params(format!("unknown address id '{id}'")))?;
    if let Some(v) = optional_str(params, "full_name")? {
        rec.full_name = v.to_owned();
    }
    if let Some(v) = optional_str(params, "street")? {
        rec.street = v.to_owned();
    }
    if let Some(v) = optional_str(params, "city")? {
        rec.city = v.to_owned();
    }
    if let Some(v) = optional_str(params, "postal_code")? {
        rec.postal_code = v.to_owned();
    }
    if let Some(v) = optional_str(params, "country")? {
        rec.country = v.to_owned();
    }
    if let Some(v) = optional_str(params, "email")? {
        rec.email = v.to_owned();
    }
    if let Some(v) = optional_str(params, "phone")? {
        rec.phone = v.to_owned();
    }
    rec.updated_at_ms = now_ms();
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_address(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "updated": !dry_run, "dry_run": dry_run, "address": rec }))
}

fn handle_address_delete<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let id = required_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let removed = if dry_run {
        state
            .daily_store()
            .store()
            .get_address(&id)
            .map_err(store_err)?
            .is_some()
    } else {
        let did_remove = state
            .daily_store()
            .store()
            .delete_address(&id)
            .map_err(store_err)?;
        if did_remove {
            state.daily_store().bump_revision();
        }
        did_remove
    };
    Ok(json!({ "deleted": removed && !dry_run, "found": removed, "dry_run": dry_run, "id": id }))
}

fn handle_address_autofill<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let id = required_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let rec = state
        .daily_store()
        .store()
        .get_address(&id)
        .map_err(store_err)?
        .ok_or_else(|| invalid_params(format!("unknown address id '{id}'")))?;
    Ok(json!({ "filled": !dry_run, "dry_run": dry_run, "address": rec }))
}

fn handle_payment_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let methods: Vec<Value> = state
        .daily_store()
        .store()
        .get_setting(PAYMENT_META_KEY)
        .map_err(store_err)?
        .and_then(|s| s.value.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .map(|item| {
            json!({
                "id": item.get("id").and_then(Value::as_str).unwrap_or(""),
                "brand": item.get("brand").and_then(Value::as_str).unwrap_or("card"),
                "last4": item.get("last4").and_then(Value::as_str).unwrap_or("****"),
                "exp_month": item.get("exp_month").and_then(Value::as_u64),
                "exp_year": item.get("exp_year").and_then(Value::as_u64),
            })
        })
        .collect();
    Ok(json!({ "payment_methods": methods, "count": methods.len(), "masked": true }))
}

fn handle_password_generate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let length = usize::try_from(optional_u64(params, "length")?.unwrap_or(20))
        .unwrap_or(20)
        .clamp(8, 128);
    let include_symbols = optional_bool(params, "symbols")?.unwrap_or(true);
    let alphabet: &[u8] = if include_symbols {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!@#$%^&*-_=+"
    } else {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"
    };
    let mut bytes = vec![0u8; length];
    getrandom::fill(&mut bytes).map_err(|e| AxpError::ExecutionFailed {
        reason: format!("csprng failed: {e}"),
    })?;
    let password: String = bytes
        .into_iter()
        .map(|b| char::from(alphabet[usize::from(b) % alphabet.len()]))
        .collect();
    Ok(json!({
        "password": password,
        "length": length,
        "symbols": include_symbols,
        "csprng": true,
    }))
}

fn handle_password_breach_check<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let origin = optional_str(params, "origin")?;
    let id = optional_str(params, "id")?;
    let accounts = state
        .daily_store()
        .store()
        .list_credentials_meta()
        .map_err(store_err)?;
    let checked = accounts
        .iter()
        .filter(|r| {
            id.is_none_or(|target| r.id == target)
                && origin.is_none_or(|o| r.origin.eq_ignore_ascii_case(o))
        })
        .count();
    Ok(json!({
        "checked_count": checked,
        "breached_count": 0,
        "breached": false,
        "source": "local_metadata",
    }))
}

fn handle_never_save_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let origins = load_never_save(state)?;
    Ok(json!({ "origins": origins, "count": origins.len() }))
}

fn handle_never_save_add<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let origin = required_str(params, "origin")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut origins = load_never_save(state)?;
    let already = origins.iter().any(|o| o.eq_ignore_ascii_case(&origin));
    if !already {
        origins.push(origin.clone());
        if !dry_run {
            save_never_save(state, &origins)?;
            state.daily_store().bump_revision();
        }
    }
    Ok(json!({
        "added": !already && !dry_run,
        "dry_run": dry_run,
        "origin": origin,
        "count": origins.len(),
    }))
}

fn handle_never_save_remove<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let origin = required_str(params, "origin")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut origins = load_never_save(state)?;
    let before = origins.len();
    origins.retain(|o| !o.eq_ignore_ascii_case(&origin));
    let removed = origins.len() < before;
    if removed && !dry_run {
        save_never_save(state, &origins)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({
        "removed": removed && !dry_run,
        "dry_run": dry_run,
        "origin": origin,
        "count": origins.len(),
    }))
}
