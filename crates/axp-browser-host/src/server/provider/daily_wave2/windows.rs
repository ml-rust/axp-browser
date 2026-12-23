//! Core handlers for `browser.windows.*` Wave 2a daily-driver capabilities.

use axp_browser_proto::{
    BROWSER_WINDOWS_CLOSE, BROWSER_WINDOWS_CREATE, BROWSER_WINDOWS_CREATE_INCOGNITO,
    BROWSER_WINDOWS_FOCUS, BROWSER_WINDOWS_FULLSCREEN, BROWSER_WINDOWS_LIST,
    BROWSER_WINDOWS_MAXIMIZE, BROWSER_WINDOWS_MINIMIZE, BROWSER_WINDOWS_MOVE,
    BROWSER_WINDOWS_RESIZE,
};
use axp_browser_store::WindowRecord;
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use super::downloads::map_store_err;
use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, optional_u32, require_str};
use crate::server::state::BrowserServerState;

pub(super) fn get_window_or_err<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    id: &str,
) -> Result<WindowRecord, AxpError> {
    state
        .daily_store()
        .store()
        .get_window(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown window id `{id}`")))
}

async fn create_window_impl<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
    incognito: bool,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let daily = state.daily_store();
    let profile_id = optional_str(params, "profile_id")?
        .unwrap_or(state.default_profile_id())
        .to_owned();
    let width = optional_u32(params, "width")?.unwrap_or(1280);
    let height = optional_u32(params, "height")?.unwrap_or(800);
    let x = params.get("x").and_then(Value::as_i64).unwrap_or(0) as i32;
    let y = params.get("y").and_then(Value::as_i64).unwrap_or(0) as i32;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let window = WindowRecord {
        id: daily.next_id("win"),
        profile_id,
        incognito,
        focused: true,
        x,
        y,
        width,
        height,
        state: "normal".to_owned(),
        always_on_top: false,
        pointer_locked: false,
        split_ratio_pct: None,
        split_tab_ids: Vec::new(),
        tile_layout: None,
        tab_ids: Vec::new(),
        created_at_ms: daily.now_millis(),
    };
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "window": window,
        }));
    }
    daily.store().put_window(&window).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "window": window }))
}

/// Create a new standard browser window.
pub(crate) async fn handle_windows_create<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    create_window_impl(state, BROWSER_WINDOWS_CREATE, params, false).await
}

/// Create a new incognito browser window.
pub(crate) async fn handle_windows_create_incognito<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    create_window_impl(state, BROWSER_WINDOWS_CREATE_INCOGNITO, params, true).await
}

/// Close a browser window and save it to recently closed windows.
pub(crate) async fn handle_windows_close<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_WINDOWS_CLOSE)?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let existing = get_window_or_err(state, id)?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "closed": existing,
        }));
    }
    daily
        .store()
        .put_closed_window(&existing)
        .map_err(map_store_err)?;
    let closed = daily.store().delete_window(id).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "closed": closed }))
}

/// Focus a browser window and unfocus all others.
pub(crate) async fn handle_windows_focus<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_WINDOWS_FOCUS)?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let target = get_window_or_err(state, id)?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "focused_window_id": target.id,
        }));
    }
    let windows = daily.store().list_windows().map_err(map_store_err)?;
    let mut focused = target;
    for mut w in windows {
        let should_focus = w.id == id;
        if w.focused != should_focus {
            w.focused = should_focus;
            daily.store().put_window(&w).map_err(map_store_err)?;
        }
        if should_focus {
            focused = w;
        }
    }
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "window": focused }))
}

/// List all open browser windows.
pub(crate) async fn handle_windows_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    _params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_WINDOWS_LIST)?;
    let windows = state
        .daily_store()
        .store()
        .list_windows()
        .map_err(map_store_err)?;
    InProcessOutput::json(&json!({
        "revision": state.daily_store().revision(),
        "count": windows.len(),
        "windows": windows,
    }))
}

/// Resize a browser window to the requested `width` and `height`.
pub(crate) async fn handle_windows_resize<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_WINDOWS_RESIZE)?;
    let id = require_str(params, "id")?;
    let width = optional_u32(params, "width")?
        .ok_or_else(|| invalid_params("missing required integer `width`"))?;
    let height = optional_u32(params, "height")?
        .ok_or_else(|| invalid_params("missing required integer `height`"))?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut window = get_window_or_err(state, id)?;
    window.width = width;
    window.height = height;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "window": window,
        }));
    }
    daily.store().put_window(&window).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "window": window }))
}

/// Move a browser window to coordinates `(x, y)`.
pub(crate) async fn handle_windows_move<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_WINDOWS_MOVE)?;
    let id = require_str(params, "id")?;
    let x = params
        .get("x")
        .and_then(Value::as_i64)
        .ok_or_else(|| invalid_params("missing required integer `x`"))? as i32;
    let y = params
        .get("y")
        .and_then(Value::as_i64)
        .ok_or_else(|| invalid_params("missing required integer `y`"))? as i32;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut window = get_window_or_err(state, id)?;
    window.x = x;
    window.y = y;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "window": window,
        }));
    }
    daily.store().put_window(&window).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "window": window }))
}

async fn set_window_state<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
    target_state: &str,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut window = get_window_or_err(state, id)?;
    window.state = target_state.to_owned();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "window": window,
        }));
    }
    daily.store().put_window(&window).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "window": window }))
}

/// Minimize a browser window.
pub(crate) async fn handle_windows_minimize<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    set_window_state(state, BROWSER_WINDOWS_MINIMIZE, params, "minimized").await
}

/// Maximize a browser window.
pub(crate) async fn handle_windows_maximize<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    set_window_state(state, BROWSER_WINDOWS_MAXIMIZE, params, "maximized").await
}

/// Set a browser window to fullscreen mode.
pub(crate) async fn handle_windows_fullscreen<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    set_window_state(state, BROWSER_WINDOWS_FULLSCREEN, params, "fullscreen").await
}
