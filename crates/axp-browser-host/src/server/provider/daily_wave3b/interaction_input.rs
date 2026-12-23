//! Keyboard, IME, pointer, wheel, touch, and pinch handlers for Wave 3b `browser.interaction.*` (14 ops).

use axp_browser_proto::{
    BROWSER_INTERACTION_IME_COMMIT, BROWSER_INTERACTION_IME_START, BROWSER_INTERACTION_IME_UPDATE,
    BROWSER_INTERACTION_KEY_CHORD, BROWSER_INTERACTION_KEY_DOWN, BROWSER_INTERACTION_KEY_UP,
    BROWSER_INTERACTION_PINCH_ZOOM, BROWSER_INTERACTION_POINTER_DOWN,
    BROWSER_INTERACTION_POINTER_MOVE, BROWSER_INTERACTION_POINTER_UP,
    BROWSER_INTERACTION_TOUCH_LONG_PRESS, BROWSER_INTERACTION_TOUCH_SWIPE,
    BROWSER_INTERACTION_TOUCH_TAP, BROWSER_INTERACTION_WHEEL_SCROLL,
};
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use super::interaction::{load_or_default_state, require_tab_id, save_state};
use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::optional_str;
use crate::server::state::BrowserServerState;

pub(super) fn dispatch_input<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_INTERACTION_KEY_DOWN => Some(handle_key_event(
            state,
            params,
            BROWSER_INTERACTION_KEY_DOWN,
            "key_down",
        )),
        BROWSER_INTERACTION_KEY_UP => Some(handle_key_event(
            state,
            params,
            BROWSER_INTERACTION_KEY_UP,
            "key_up",
        )),
        BROWSER_INTERACTION_KEY_CHORD => Some(handle_key_event(
            state,
            params,
            BROWSER_INTERACTION_KEY_CHORD,
            "key_chord",
        )),
        BROWSER_INTERACTION_IME_START => Some(handle_ime_start(state, params)),
        BROWSER_INTERACTION_IME_UPDATE => Some(handle_ime_update(state, params)),
        BROWSER_INTERACTION_IME_COMMIT => Some(handle_ime_commit(state, params)),
        BROWSER_INTERACTION_POINTER_DOWN => Some(handle_input_event(
            state,
            params,
            BROWSER_INTERACTION_POINTER_DOWN,
            "pointer_down",
        )),
        BROWSER_INTERACTION_POINTER_MOVE => Some(handle_input_event(
            state,
            params,
            BROWSER_INTERACTION_POINTER_MOVE,
            "pointer_move",
        )),
        BROWSER_INTERACTION_POINTER_UP => Some(handle_input_event(
            state,
            params,
            BROWSER_INTERACTION_POINTER_UP,
            "pointer_up",
        )),
        BROWSER_INTERACTION_WHEEL_SCROLL => Some(handle_input_event(
            state,
            params,
            BROWSER_INTERACTION_WHEEL_SCROLL,
            "wheel_scroll",
        )),
        BROWSER_INTERACTION_TOUCH_TAP => Some(handle_input_event(
            state,
            params,
            BROWSER_INTERACTION_TOUCH_TAP,
            "touch_tap",
        )),
        BROWSER_INTERACTION_TOUCH_LONG_PRESS => Some(handle_input_event(
            state,
            params,
            BROWSER_INTERACTION_TOUCH_LONG_PRESS,
            "touch_long_press",
        )),
        BROWSER_INTERACTION_TOUCH_SWIPE => Some(handle_input_event(
            state,
            params,
            BROWSER_INTERACTION_TOUCH_SWIPE,
            "touch_swipe",
        )),
        BROWSER_INTERACTION_PINCH_ZOOM => Some(handle_input_event(
            state,
            params,
            BROWSER_INTERACTION_PINCH_ZOOM,
            "pinch_zoom",
        )),
        _ => None,
    }
}

pub(super) fn handle_key_event<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    cap: &str,
    action: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = require_tab_id(params)?;
    let key = optional_str(params, "key")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(json!({ "tab_id": tab_id, "action": action, "key": key, "dry_run": true }));
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    let revision = save_state(daily, &mut rec)?;
    Ok(json!({ "tab_id": tab_id, "action": action, "key": key, "revision": revision }))
}

pub(super) fn handle_ime_start<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_INTERACTION_IME_START,
    )?;
    let tab_id = require_tab_id(params)?;
    let text = optional_str(params, "text")?.unwrap_or("");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(
            json!({ "tab_id": tab_id, "ime_active": true, "ime_text": text, "dry_run": true }),
        );
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    rec.ime_active = true;
    rec.ime_text = text.to_owned();
    let revision = save_state(daily, &mut rec)?;
    Ok(
        json!({ "tab_id": tab_id, "ime_active": true, "ime_text": rec.ime_text, "revision": revision }),
    )
}

pub(super) fn handle_ime_update<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_INTERACTION_IME_UPDATE,
    )?;
    let tab_id = require_tab_id(params)?;
    let text = optional_str(params, "text")?.unwrap_or("");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(
            json!({ "tab_id": tab_id, "ime_active": true, "ime_text": text, "dry_run": true }),
        );
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    rec.ime_active = true;
    rec.ime_text = text.to_owned();
    let revision = save_state(daily, &mut rec)?;
    Ok(
        json!({ "tab_id": tab_id, "ime_active": true, "ime_text": rec.ime_text, "revision": revision }),
    )
}

pub(super) fn handle_ime_commit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_INTERACTION_IME_COMMIT,
    )?;
    let tab_id = require_tab_id(params)?;
    let text = optional_str(params, "text")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(
            json!({ "tab_id": tab_id, "ime_active": false, "ime_text": text, "dry_run": true }),
        );
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    rec.ime_active = false;
    if let Some(t) = text {
        rec.ime_text = t.to_owned();
    }
    let committed = rec.ime_text.clone();
    let revision = save_state(daily, &mut rec)?;
    Ok(
        json!({ "tab_id": tab_id, "ime_active": false, "committed": committed, "revision": revision }),
    )
}

pub(super) fn handle_input_event<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    cap: &str,
    action: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return Ok(json!({ "tab_id": tab_id, "action": action, "dry_run": true }));
    }
    let daily = state.daily_store();
    let mut rec = load_or_default_state(daily, tab_id)?;
    let revision = save_state(daily, &mut rec)?;
    Ok(json!({ "tab_id": tab_id, "action": action, "revision": revision }))
}
