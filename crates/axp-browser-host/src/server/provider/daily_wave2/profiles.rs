//! Handlers for `browser.profiles.*` Wave 2a daily-driver capabilities.

use axp_browser_proto::{
    BROWSER_PROFILES_CONFIGURE, BROWSER_PROFILES_CREATE, BROWSER_PROFILES_DELETE,
    BROWSER_PROFILES_ISOLATE, BROWSER_PROFILES_LIST, BROWSER_PROFILES_SWITCH,
};
use axp_browser_store::ProfileRecord;
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use super::downloads::map_store_err;
use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, require_str};
use crate::server::state::BrowserServerState;

fn get_profile_or_err<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    id: &str,
) -> Result<ProfileRecord, AxpError> {
    state
        .daily_store()
        .store()
        .get_profile(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown profile id `{id}`")))
}

/// List all stored browser profiles.
pub(crate) async fn handle_profiles_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    _params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_PROFILES_LIST)?;
    let profiles = state
        .daily_store()
        .store()
        .list_profiles()
        .map_err(map_store_err)?;
    InProcessOutput::json(&json!({
        "revision": state.daily_store().revision(),
        "count": profiles.len(),
        "profiles": profiles,
    }))
}

/// Create a new browser profile record.
pub(crate) async fn handle_profiles_create<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_PROFILES_CREATE)?;
    let name = require_str(params, "name")?;
    let isolated = optional_bool(params, "isolated")?.unwrap_or(false);
    let settings_json = match params.get("settings") {
        Some(v) => v.to_string(),
        None => "{}".to_owned(),
    };
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let id = optional_str(params, "id")?
        .map(str::to_owned)
        .unwrap_or_else(|| daily.next_id("prof"));
    let profile = ProfileRecord {
        id,
        name: name.to_owned(),
        isolated,
        active: false,
        settings_json,
        created_at_ms: daily.now_millis(),
    };
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "profile": profile,
        }));
    }
    daily.store().put_profile(&profile).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "profile": profile }))
}

/// Switch the active browser profile.
pub(crate) async fn handle_profiles_switch<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_PROFILES_SWITCH)?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let target = get_profile_or_err(state, id)?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "active_profile_id": target.id,
        }));
    }
    let profiles = daily.store().list_profiles().map_err(map_store_err)?;
    let mut active_profile = target.clone();
    for mut p in profiles {
        let should_be_active = p.id == id;
        if p.active != should_be_active {
            p.active = should_be_active;
            daily.store().put_profile(&p).map_err(map_store_err)?;
        }
        if should_be_active {
            active_profile = p;
        }
    }
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "profile": active_profile,
    }))
}

/// Configure a profile's name or settings JSON.
pub(crate) async fn handle_profiles_configure<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_PROFILES_CONFIGURE,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut profile = get_profile_or_err(state, id)?;
    if let Some(name) = optional_str(params, "name")? {
        profile.name = name.to_owned();
    }
    if let Some(settings) = params.get("settings") {
        profile.settings_json = settings.to_string();
    }
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "profile": profile,
        }));
    }
    daily.store().put_profile(&profile).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "profile": profile }))
}

/// Toggle or set isolated storage mode on a profile.
pub(crate) async fn handle_profiles_isolate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_PROFILES_ISOLATE)?;
    let id = require_str(params, "id")?;
    let isolated = optional_bool(params, "isolated")?.unwrap_or(true);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut profile = get_profile_or_err(state, id)?;
    profile.isolated = isolated;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "profile": profile,
        }));
    }
    daily.store().put_profile(&profile).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "profile": profile }))
}

/// Delete a browser profile (refuses to delete `"default"`).
pub(crate) async fn handle_profiles_delete<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_PROFILES_DELETE)?;
    let id = require_str(params, "id")?;
    if id == "default" {
        return Err(invalid_params("cannot delete the `default` profile"));
    }
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let existing = get_profile_or_err(state, id)?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "removed": existing,
        }));
    }
    let removed = daily.store().delete_profile(id).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "removed": removed }))
}
