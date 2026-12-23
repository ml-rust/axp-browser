//! Handlers for `browser.settings.*` Wave 1 daily-driver capabilities.

use axp_browser_proto::{
    BROWSER_SETTINGS_ACCESSIBILITY_APPEARANCE, BROWSER_SETTINGS_ACCESSIBILITY_KEYBOARD_NAV,
    BROWSER_SETTINGS_ACCESSIBILITY_READER_MODE, BROWSER_SETTINGS_ACCESSIBILITY_ZOOM,
    BROWSER_SETTINGS_MODIFY, BROWSER_SETTINGS_READ, BROWSER_SETTINGS_RESET,
    BROWSER_SETTINGS_SEARCH,
};
use axp_browser_store::{StoreError, StoredSetting};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, require_str};
use crate::server::state::BrowserServerState;

fn map_store_err(err: StoreError) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

fn save_setting_op<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    key: &str,
    value: Value,
    category: &str,
    dry_run: bool,
) -> Result<InProcessOutput, AxpError> {
    let daily = state.daily_store();
    let setting = StoredSetting {
        key: key.to_owned(),
        value,
        category: category.to_owned(),
        updated_at_millis: daily.now_millis(),
    };
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "revision": daily.revision(), "setting": setting,
        }));
    }
    daily.store().set_setting(&setting).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "setting": setting }))
}

/// Read one setting by `key`, or list all settings when `key` is omitted.
pub(crate) async fn handle_settings_read<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_SETTINGS_READ)?;
    let daily = state.daily_store();
    if let Some(key) = optional_str(params, "key")? {
        let setting = daily.store().get_setting(key).map_err(map_store_err)?;
        return InProcessOutput::json(&json!({
            "revision": daily.revision(),
            "key": key,
            "setting": setting,
        }));
    }
    let settings = daily.store().list_settings().map_err(map_store_err)?;
    InProcessOutput::json(&json!({
        "revision": daily.revision(),
        "count": settings.len(),
        "settings": settings,
    }))
}

/// Search settings by case-insensitive substring match on `key` or `category`.
pub(crate) async fn handle_settings_search<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_SETTINGS_SEARCH)?;
    let query = require_str(params, "query")?;
    let settings = state
        .daily_store()
        .store()
        .search_settings(query)
        .map_err(map_store_err)?;
    InProcessOutput::json(&json!({
        "revision": state.daily_store().revision(),
        "query": query,
        "count": settings.len(),
        "settings": settings,
    }))
}

/// Modify a browser setting by `key`, `value`, and optional `category`.
pub(crate) async fn handle_settings_modify<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_SETTINGS_MODIFY)?;
    let key = require_str(params, "key")?;
    let value = params
        .get("value")
        .cloned()
        .ok_or_else(|| invalid_params("missing required field `value`"))?;
    let category = optional_str(params, "category")?.unwrap_or("general");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    save_setting_op(state, key, value, category, dry_run)
}

/// Reset all stored browser settings to defaults.
pub(crate) async fn handle_settings_reset<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_SETTINGS_RESET)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "revision": daily.revision(), "reset": false,
        }));
    }
    daily.store().reset_settings().map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "reset": true }))
}

/// Configure accessibility zoom level.
pub(crate) async fn handle_settings_accessibility_zoom<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_SETTINGS_ACCESSIBILITY_ZOOM,
    )?;
    let value = params
        .get("percent")
        .or_else(|| params.get("value"))
        .cloned()
        .ok_or_else(|| invalid_params("missing required field `percent`"))?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    save_setting_op(state, "accessibility.zoom", value, "accessibility", dry_run)
}

/// Toggle or configure accessibility reader mode.
pub(crate) async fn handle_settings_accessibility_reader_mode<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_SETTINGS_ACCESSIBILITY_READER_MODE,
    )?;
    let enabled = optional_bool(params, "enabled")?.unwrap_or(true);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    save_setting_op(
        state,
        "accessibility.reader_mode",
        Value::Bool(enabled),
        "accessibility",
        dry_run,
    )
}

/// Toggle or configure accessibility keyboard navigation.
pub(crate) async fn handle_settings_accessibility_keyboard_nav<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_SETTINGS_ACCESSIBILITY_KEYBOARD_NAV,
    )?;
    let enabled = optional_bool(params, "enabled")?.unwrap_or(true);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    save_setting_op(
        state,
        "accessibility.keyboard_nav",
        Value::Bool(enabled),
        "accessibility",
        dry_run,
    )
}

/// Configure accessibility appearance preferences (theme, contrast, font scale).
pub(crate) async fn handle_settings_accessibility_appearance<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_SETTINGS_ACCESSIBILITY_APPEARANCE,
    )?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut obj = serde_json::Map::new();
    for field in ["theme", "contrast", "font_scale"] {
        if let Some(v) = params.get(field) {
            obj.insert(field.to_owned(), v.clone());
        }
    }
    save_setting_op(
        state,
        "accessibility.appearance",
        Value::Object(obj),
        "accessibility",
        dry_run,
    )
}
