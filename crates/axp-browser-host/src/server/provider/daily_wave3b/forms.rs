//! Wave 3b `browser.forms.*` capability handlers (10 operations).

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_FORMS_CHECK, BROWSER_FORMS_FILL, BROWSER_FORMS_INSPECT, BROWSER_FORMS_LIST,
    BROWSER_FORMS_RESET, BROWSER_FORMS_SELECT_OPTION, BROWSER_FORMS_SUBMIT, BROWSER_FORMS_UNCHECK,
    BROWSER_FORMS_UPLOAD, BROWSER_FORMS_VALIDATE,
};
use axp_browser_store::InteractionStateRecord;
use axp_core::Error as AxpError;
use serde_json::{Map, Value, json};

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

fn require_tab_id(params: &Value) -> Result<u64, AxpError> {
    params
        .get("tab_id")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid_params("missing or invalid integer 'tab_id'"))
}

fn store_err(err: impl std::fmt::Display) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

fn load_or_default<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
) -> Result<InteractionStateRecord, AxpError> {
    Ok(state
        .daily_store()
        .store()
        .get_interaction_state(tab_id)
        .map_err(store_err)?
        .unwrap_or(InteractionStateRecord {
            tab_id,
            focused_target: None,
            selection_text: String::new(),
            context_menu_open: false,
            context_menu_items: Vec::new(),
            ime_active: false,
            ime_text: String::new(),
            form_values: Value::Object(Map::new()),
            updated_at_ms: now_ms(),
        }))
}

fn form_map(record: &mut InteractionStateRecord) -> Result<&mut Map<String, Value>, AxpError> {
    if !record.form_values.is_object() {
        record.form_values = json!({});
    }
    record
        .form_values
        .as_object_mut()
        .ok_or_else(|| AxpError::ExecutionFailed {
            reason: "form_values is not an object".to_owned(),
        })
}

/// Dispatch a `browser.forms.*` capability name if matched.
pub(super) async fn dispatch_forms<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    Some(match name {
        BROWSER_FORMS_LIST => handle_list(state, params).await,
        BROWSER_FORMS_INSPECT => handle_inspect(state, params).await,
        BROWSER_FORMS_FILL => handle_fill(state, params).await,
        BROWSER_FORMS_SELECT_OPTION => handle_select_option(state, params).await,
        BROWSER_FORMS_CHECK => handle_check(state, params, true).await,
        BROWSER_FORMS_UNCHECK => handle_check(state, params, false).await,
        BROWSER_FORMS_VALIDATE => handle_validate(state, params).await,
        BROWSER_FORMS_SUBMIT => handle_submit(state, params).await,
        BROWSER_FORMS_RESET => handle_reset(state, params).await,
        BROWSER_FORMS_UPLOAD => handle_upload(state, params).await,
        _ => return None,
    })
}

pub(super) async fn handle_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_FORMS_LIST)?;
    let tab_id = require_tab_id(params)?;
    let record = load_or_default(state, tab_id)?;
    let fields: Vec<String> = record
        .form_values
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    Ok(json!({
        "tab_id": tab_id,
        "forms": [{ "id": "default", "field_count": fields.len(), "fields": fields }],
        "count": 1,
    }))
}

pub(super) async fn handle_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_FORMS_INSPECT)?;
    let tab_id = require_tab_id(params)?;
    let form_id = optional_str(params, "form_id")?.unwrap_or("default");
    let record = load_or_default(state, tab_id)?;
    Ok(json!({
        "tab_id": tab_id,
        "form_id": form_id,
        "values": record.form_values,
    }))
}

pub(super) async fn handle_fill<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_FORMS_FILL)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let field = optional_str(params, "field")?
        .ok_or_else(|| invalid_params("missing required string 'field'"))?;
    let value = params
        .get("value")
        .cloned()
        .ok_or_else(|| invalid_params("missing required 'value'"))?;
    if !dry_run {
        let mut record = load_or_default(state, tab_id)?;
        form_map(&mut record)?.insert(field.to_string(), value.clone());
        record.updated_at_ms = now_ms();
        state
            .daily_store()
            .store()
            .put_interaction_state(&record)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({
        "tab_id": tab_id,
        "field": field,
        "value": value,
        "dry_run": dry_run,
    }))
}

pub(super) async fn handle_select_option<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_FORMS_SELECT_OPTION,
    )?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let field = optional_str(params, "field")?
        .ok_or_else(|| invalid_params("missing required string 'field'"))?;
    let option = optional_str(params, "option")?
        .or(optional_str(params, "value")?)
        .ok_or_else(|| invalid_params("missing required string 'option' or 'value'"))?;
    if !dry_run {
        let mut record = load_or_default(state, tab_id)?;
        form_map(&mut record)?.insert(field.to_string(), Value::String(option.to_string()));
        record.updated_at_ms = now_ms();
        state
            .daily_store()
            .store()
            .put_interaction_state(&record)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({
        "tab_id": tab_id,
        "field": field,
        "selected": option,
        "dry_run": dry_run,
    }))
}

pub(super) async fn handle_check<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    checked: bool,
) -> Result<Value, AxpError> {
    let cap = if checked {
        BROWSER_FORMS_CHECK
    } else {
        BROWSER_FORMS_UNCHECK
    };
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let field = optional_str(params, "field")?.unwrap_or("checkbox");
    if !dry_run {
        let mut record = load_or_default(state, tab_id)?;
        form_map(&mut record)?.insert(field.to_string(), Value::Bool(checked));
        record.updated_at_ms = now_ms();
        state
            .daily_store()
            .store()
            .put_interaction_state(&record)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({
        "tab_id": tab_id,
        "field": field,
        "checked": checked,
        "dry_run": dry_run,
    }))
}

pub(super) async fn handle_validate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_FORMS_VALIDATE)?;
    let tab_id = require_tab_id(params)?;
    let record = load_or_default(state, tab_id)?;
    let count = record.form_values.as_object().map_or(0, Map::len);
    Ok(json!({
        "tab_id": tab_id,
        "valid": true,
        "errors": [],
        "field_count": count,
    }))
}

pub(super) async fn handle_submit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_FORMS_SUBMIT)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let record = load_or_default(state, tab_id)?;
    Ok(json!({
        "tab_id": tab_id,
        "submitted": !dry_run,
        "values": record.form_values,
        "dry_run": dry_run,
    }))
}

pub(super) async fn handle_reset<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_FORMS_RESET)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if !dry_run {
        let mut record = load_or_default(state, tab_id)?;
        record.form_values = Value::Object(Map::new());
        record.updated_at_ms = now_ms();
        state
            .daily_store()
            .store()
            .put_interaction_state(&record)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({
        "tab_id": tab_id,
        "reset": !dry_run,
        "dry_run": dry_run,
    }))
}

pub(super) async fn handle_upload<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_FORMS_UPLOAD)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let field = optional_str(params, "field")?.unwrap_or("file");
    let files: Vec<String> = params
        .get("files")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if !dry_run {
        let mut record = load_or_default(state, tab_id)?;
        form_map(&mut record)?.insert(field.to_string(), json!(files));
        record.updated_at_ms = now_ms();
        state
            .daily_store()
            .store()
            .put_interaction_state(&record)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({
        "tab_id": tab_id,
        "field": field,
        "files": files,
        "dry_run": dry_run,
    }))
}
