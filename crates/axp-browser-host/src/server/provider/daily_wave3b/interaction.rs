//! Mouse, focus, scroll, context-menu, and dialog handlers for Wave 3b `browser.interaction.*` (20 ops).

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_INTERACTION_BLUR, BROWSER_INTERACTION_CLICK, BROWSER_INTERACTION_CONTEXT_MENU_DISMISS,
    BROWSER_INTERACTION_CONTEXT_MENU_INVOKE, BROWSER_INTERACTION_CONTEXT_MENU_LIST,
    BROWSER_INTERACTION_CONTEXT_MENU_OPEN, BROWSER_INTERACTION_DIALOG_ACCEPT,
    BROWSER_INTERACTION_DIALOG_CANCEL, BROWSER_INTERACTION_DIALOG_INSPECT,
    BROWSER_INTERACTION_DIALOG_RESPOND, BROWSER_INTERACTION_DOUBLE_CLICK,
    BROWSER_INTERACTION_DRAG_DROP, BROWSER_INTERACTION_FOCUS, BROWSER_INTERACTION_HOVER,
    BROWSER_INTERACTION_PRESS_KEY, BROWSER_INTERACTION_SCROLL,
    BROWSER_INTERACTION_SCROLL_INTO_VIEW, BROWSER_INTERACTION_SECONDARY_CLICK,
    BROWSER_INTERACTION_SELECT_TEXT, BROWSER_INTERACTION_TYPE_TEXT,
};
use axp_browser_store::{DialogRecord, InteractionStateRecord, StoreError};
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::daily_store::DailyStoreHandle;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, require_u64};
use crate::server::state::BrowserServerState;

pub(super) fn map_store_err(err: StoreError) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub(super) fn require_tab_id(params: &Value) -> Result<u64, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    if tab_id == 0 {
        return Err(invalid_params("tab_id must be a positive integer"));
    }
    Ok(tab_id)
}

pub(super) fn load_or_default_state(
    daily: &DailyStoreHandle,
    tab_id: u64,
) -> Result<InteractionStateRecord, AxpError> {
    if let Some(record) = daily
        .store()
        .get_interaction_state(tab_id)
        .map_err(map_store_err)?
    {
        return Ok(record);
    }
    Ok(InteractionStateRecord {
        tab_id,
        focused_target: None,
        selection_text: String::new(),
        context_menu_open: false,
        context_menu_items: Vec::new(),
        ime_active: false,
        ime_text: String::new(),
        form_values: json!({}),
        updated_at_ms: now_ms(),
    })
}

pub(super) fn save_state(
    daily: &DailyStoreHandle,
    record: &mut InteractionStateRecord,
) -> Result<u64, AxpError> {
    record.updated_at_ms = now_ms();
    daily
        .store()
        .put_interaction_state(record)
        .map_err(map_store_err)?;
    Ok(daily.bump_revision())
}

pub(super) fn load_or_default_dialog(
    daily: &DailyStoreHandle,
    tab_id: u64,
) -> Result<DialogRecord, AxpError> {
    if let Some(record) = daily.store().get_dialog(tab_id).map_err(map_store_err)? {
        return Ok(record);
    }
    Ok(DialogRecord {
        tab_id,
        open: false,
        kind: "alert".to_owned(),
        message: String::new(),
        default_prompt: None,
        last_action: None,
        last_response: None,
        updated_at_ms: now_ms(),
    })
}

pub(super) fn save_dialog(
    daily: &DailyStoreHandle,
    record: &mut DialogRecord,
) -> Result<u64, AxpError> {
    record.updated_at_ms = now_ms();
    daily.store().put_dialog(record).map_err(map_store_err)?;
    Ok(daily.bump_revision())
}

/// Dispatch all 34 Wave 3b `browser.interaction.*` capabilities.
pub(super) async fn dispatch_interaction<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_mouse_focus(state, name, params) {
        return Some(res);
    }
    if let Some(res) = dispatch_menus_dialogs(state, name, params) {
        return Some(res);
    }
    super::interaction_input::dispatch_input(state, name, params)
}

fn dispatch_mouse_focus<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_INTERACTION_CLICK => Some(handle_pointer_action(
            state,
            params,
            BROWSER_INTERACTION_CLICK,
            "click",
        )),
        BROWSER_INTERACTION_DOUBLE_CLICK => Some(handle_pointer_action(
            state,
            params,
            BROWSER_INTERACTION_DOUBLE_CLICK,
            "double_click",
        )),
        BROWSER_INTERACTION_SECONDARY_CLICK => Some(handle_pointer_action(
            state,
            params,
            BROWSER_INTERACTION_SECONDARY_CLICK,
            "secondary_click",
        )),
        BROWSER_INTERACTION_HOVER => Some(handle_pointer_action(
            state,
            params,
            BROWSER_INTERACTION_HOVER,
            "hover",
        )),
        BROWSER_INTERACTION_FOCUS => Some(handle_focus(state, params)),
        BROWSER_INTERACTION_BLUR => Some(handle_blur(state, params)),
        BROWSER_INTERACTION_TYPE_TEXT => Some(handle_type_text(state, params)),
        BROWSER_INTERACTION_PRESS_KEY => Some(handle_press_key(state, params)),
        BROWSER_INTERACTION_SCROLL => Some(handle_scroll(
            state,
            params,
            BROWSER_INTERACTION_SCROLL,
            "scroll",
        )),
        BROWSER_INTERACTION_SCROLL_INTO_VIEW => Some(handle_scroll(
            state,
            params,
            BROWSER_INTERACTION_SCROLL_INTO_VIEW,
            "scroll_into_view",
        )),
        BROWSER_INTERACTION_DRAG_DROP => Some(handle_drag_drop(state, params)),
        BROWSER_INTERACTION_SELECT_TEXT => Some(handle_select_text(state, params)),
        _ => None,
    }
}

fn dispatch_menus_dialogs<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_INTERACTION_CONTEXT_MENU_OPEN => Some(handle_context_menu_open(state, params)),
        BROWSER_INTERACTION_CONTEXT_MENU_LIST => Some(handle_context_menu_list(state, params)),
        BROWSER_INTERACTION_CONTEXT_MENU_INVOKE => Some(handle_context_menu_invoke(state, params)),
        BROWSER_INTERACTION_CONTEXT_MENU_DISMISS => {
            Some(handle_context_menu_dismiss(state, params))
        }
        BROWSER_INTERACTION_DIALOG_INSPECT => Some(handle_dialog_inspect(state, params)),
        BROWSER_INTERACTION_DIALOG_ACCEPT => Some(handle_dialog_action(
            state,
            params,
            BROWSER_INTERACTION_DIALOG_ACCEPT,
            "accept",
        )),
        BROWSER_INTERACTION_DIALOG_CANCEL => Some(handle_dialog_action(
            state,
            params,
            BROWSER_INTERACTION_DIALOG_CANCEL,
            "cancel",
        )),
        BROWSER_INTERACTION_DIALOG_RESPOND => Some(handle_dialog_respond(state, params)),
        _ => None,
    }
}

pub(super) fn handle_pointer_action<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    cap: &str,
    action: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = require_tab_id(params)?;
    let target = optional_str(params, "target")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(
            json!({ "tab_id": tab_id, "action": action, "target": target, "dry_run": true }),
        );
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    if let Some(t) = target {
        rec.focused_target = Some(t.to_owned());
    }
    let revision = save_state(daily, &mut rec)?;
    Ok(json!({ "tab_id": tab_id, "action": action, "target": target, "revision": revision }))
}

pub(super) fn handle_focus<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_INTERACTION_FOCUS)?;
    let tab_id = require_tab_id(params)?;
    let target = optional_str(params, "target")?.unwrap_or("");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(json!({ "tab_id": tab_id, "focused_target": target, "dry_run": true }));
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    rec.focused_target = Some(target.to_owned());
    let revision = save_state(daily, &mut rec)?;
    Ok(json!({ "tab_id": tab_id, "focused_target": rec.focused_target, "revision": revision }))
}

pub(super) fn handle_blur<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_INTERACTION_BLUR)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(json!({ "tab_id": tab_id, "focused_target": Value::Null, "dry_run": true }));
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    rec.focused_target = None;
    let revision = save_state(daily, &mut rec)?;
    Ok(json!({ "tab_id": tab_id, "focused_target": Value::Null, "revision": revision }))
}

pub(super) fn handle_type_text<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_INTERACTION_TYPE_TEXT,
    )?;
    let tab_id = require_tab_id(params)?;
    let text = optional_str(params, "text")?.unwrap_or("");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(json!({ "tab_id": tab_id, "text": text, "dry_run": true }));
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    rec.ime_text = text.to_owned();
    let revision = save_state(daily, &mut rec)?;
    Ok(json!({ "tab_id": tab_id, "text": text, "revision": revision }))
}

pub(super) fn handle_press_key<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_INTERACTION_PRESS_KEY,
    )?;
    let tab_id = require_tab_id(params)?;
    let key = optional_str(params, "key")?.unwrap_or("Enter");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(json!({ "tab_id": tab_id, "key": key, "dry_run": true }));
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    let revision = save_state(daily, &mut rec)?;
    Ok(json!({ "tab_id": tab_id, "key": key, "revision": revision }))
}

pub(super) fn handle_scroll<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    cap: &str,
    action: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = require_tab_id(params)?;
    let target = optional_str(params, "target")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(
            json!({ "tab_id": tab_id, "action": action, "target": target, "dry_run": true }),
        );
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    let revision = save_state(daily, &mut rec)?;
    Ok(json!({ "tab_id": tab_id, "action": action, "target": target, "revision": revision }))
}

pub(super) fn handle_drag_drop<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_INTERACTION_DRAG_DROP,
    )?;
    let tab_id = require_tab_id(params)?;
    let source = optional_str(params, "source")?;
    let target = optional_str(params, "target")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(
            json!({ "tab_id": tab_id, "source": source, "target": target, "dry_run": true }),
        );
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    let revision = save_state(daily, &mut rec)?;
    Ok(json!({ "tab_id": tab_id, "source": source, "target": target, "revision": revision }))
}

pub(super) fn handle_select_text<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_INTERACTION_SELECT_TEXT,
    )?;
    let tab_id = require_tab_id(params)?;
    let text = optional_str(params, "text")?.unwrap_or("");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(json!({ "tab_id": tab_id, "selection_text": text, "dry_run": true }));
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    rec.selection_text = text.to_owned();
    let revision = save_state(daily, &mut rec)?;
    Ok(json!({ "tab_id": tab_id, "selection_text": rec.selection_text, "revision": revision }))
}

pub(super) fn handle_context_menu_open<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_INTERACTION_CONTEXT_MENU_OPEN,
    )?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let default_items = vec!["Copy".to_owned(), "Paste".to_owned(), "Inspect".to_owned()];
    if dry_run {
        return Ok(
            json!({ "tab_id": tab_id, "open": true, "items": default_items, "dry_run": true }),
        );
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    rec.context_menu_open = true;
    if rec.context_menu_items.is_empty() {
        rec.context_menu_items = default_items;
    }
    let revision = save_state(daily, &mut rec)?;
    Ok(
        json!({ "tab_id": tab_id, "open": true, "items": rec.context_menu_items, "revision": revision }),
    )
}

pub(super) fn handle_context_menu_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_INTERACTION_CONTEXT_MENU_LIST,
    )?;
    let tab_id = require_tab_id(params)?;
    let rec = load_or_default_state(state.daily_store(), tab_id)?;
    Ok(json!({ "tab_id": tab_id, "open": rec.context_menu_open, "items": rec.context_menu_items }))
}

pub(super) fn handle_context_menu_invoke<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_INTERACTION_CONTEXT_MENU_INVOKE,
    )?;
    let tab_id = require_tab_id(params)?;
    let item = optional_str(params, "item")?.unwrap_or("");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(json!({ "tab_id": tab_id, "item": item, "open": false, "dry_run": true }));
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    rec.context_menu_open = false;
    let revision = save_state(daily, &mut rec)?;
    Ok(json!({ "tab_id": tab_id, "item": item, "open": false, "revision": revision }))
}

pub(super) fn handle_context_menu_dismiss<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_INTERACTION_CONTEXT_MENU_DISMISS,
    )?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(json!({ "tab_id": tab_id, "open": false, "dry_run": true }));
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    rec.context_menu_open = false;
    let revision = save_state(daily, &mut rec)?;
    Ok(json!({ "tab_id": tab_id, "open": false, "revision": revision }))
}

pub(super) fn handle_dialog_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_INTERACTION_DIALOG_INSPECT,
    )?;
    let tab_id = require_tab_id(params)?;
    let dialog = load_or_default_dialog(state.daily_store(), tab_id)?;
    Ok(json!({ "tab_id": tab_id, "dialog": dialog }))
}

pub(super) fn handle_dialog_action<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    cap: &str,
    action: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(json!({ "tab_id": tab_id, "action": action, "open": false, "dry_run": true }));
    }
    let daily = state.daily_store();
    let mut dialog = load_or_default_dialog(daily, tab_id)?;
    dialog.open = false;
    dialog.last_action = Some(action.to_owned());
    let revision = save_dialog(daily, &mut dialog)?;
    Ok(json!({ "tab_id": tab_id, "action": action, "open": false, "revision": revision }))
}

pub(super) fn handle_dialog_respond<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_INTERACTION_DIALOG_RESPOND,
    )?;
    let tab_id = require_tab_id(params)?;
    let text = optional_str(params, "text")?.unwrap_or("");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(json!({ "tab_id": tab_id, "response": text, "open": false, "dry_run": true }));
    }
    let daily = state.daily_store();
    let mut dialog = load_or_default_dialog(daily, tab_id)?;
    dialog.open = false;
    dialog.last_action = Some("respond".to_owned());
    dialog.last_response = Some(text.to_owned());
    let revision = save_dialog(daily, &mut dialog)?;
    Ok(json!({ "tab_id": tab_id, "response": text, "open": false, "revision": revision }))
}
