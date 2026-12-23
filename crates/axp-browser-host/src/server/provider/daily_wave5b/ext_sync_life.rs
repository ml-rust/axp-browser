//! Wave 5b `browser.extensions.*` (8), `browser.lifecycle.*` (7), `browser.sync.*` (6),
//! `browser.media.{audio_capture_*,stream_*}` (4), and `browser.social.submit` (1) handlers.

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_EXTENSIONS_CONFIGURE, BROWSER_EXTENSIONS_DISABLE, BROWSER_EXTENSIONS_DISCOVER,
    BROWSER_EXTENSIONS_ENABLE, BROWSER_EXTENSIONS_INSPECT, BROWSER_EXTENSIONS_INSTALL,
    BROWSER_EXTENSIONS_LIST, BROWSER_EXTENSIONS_REMOVE, BROWSER_LIFECYCLE_APPLY_UPDATE,
    BROWSER_LIFECYCLE_CHECK_UPDATE, BROWSER_LIFECYCLE_INSPECT_VERSION,
    BROWSER_LIFECYCLE_MODE_ATTACH_HEADED, BROWSER_LIFECYCLE_MODE_DETACH_HEADLESS,
    BROWSER_LIFECYCLE_QUIT, BROWSER_LIFECYCLE_RESTART, BROWSER_MEDIA_AUDIO_CAPTURE_START,
    BROWSER_MEDIA_AUDIO_CAPTURE_STOP, BROWSER_MEDIA_STREAM_START, BROWSER_MEDIA_STREAM_STOP,
    BROWSER_SOCIAL_SUBMIT, BROWSER_SYNC_CONFIGURE, BROWSER_SYNC_PAUSE,
    BROWSER_SYNC_RESOLVE_CONFLICT, BROWSER_SYNC_RESUME, BROWSER_SYNC_STATUS,
    BROWSER_SYNC_TRIGGER_SYNC,
};
use axp_browser_store::{ExtensionRecord, StoredSetting};
use axp_core::Error as AxpError;
use serde_json::{Map, Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str};
use crate::server::state::BrowserServerState;

const KEY_LIFECYCLE: &str = "lifecycle.state";
const KEY_SYNC: &str = "sync.state";
const KEY_MEDIA_STREAMS: &str = "media.streams";
const KEY_SOCIAL_SUBMISSIONS: &str = "social.submissions";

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

fn required_str<'a>(params: &'a Value, key: &str) -> Result<&'a str, AxpError> {
    optional_str(params, key)?
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid_params(format!("missing required parameter '{key}'")))
}

fn optional_str_list(params: &Value, key: &str) -> Result<Option<Vec<String>>, AxpError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let s = item
                    .as_str()
                    .ok_or_else(|| invalid_params(format!("'{key}' entries must be strings")))?;
                out.push(s.to_owned());
            }
            Ok(Some(out))
        }
        Some(_) => Err(invalid_params(format!(
            "parameter '{key}' must be an array"
        ))),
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
    if !dry_run {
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
    }
    Ok(())
}

fn default_lifecycle_state() -> Value {
    json!({
        "mode": "headless",
        "status": "running",
        "update_available": false,
        "pending_version": Value::Null,
        "last_checked_at_ms": Value::Null,
        "last_restart_at_ms": Value::Null,
        "quit_requested": false,
    })
}

fn default_sync_state() -> Value {
    json!({
        "enabled": false,
        "paused": false,
        "endpoint": Value::Null,
        "categories": ["bookmarks", "history", "settings"],
        "last_sync_at_ms": Value::Null,
        "sync_count": 0,
        "conflicts": [],
    })
}

fn require_extension<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    id: &str,
) -> Result<ExtensionRecord, AxpError> {
    state
        .daily_store()
        .store()
        .get_extension(id)
        .map_err(store_err)?
        .ok_or_else(|| AxpError::ExecutionFailed {
            reason: format!("extension not found: {id}"),
        })
}

fn cap<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<(), AxpError> {
    check_cap(state, state.default_profile_id(), name)
}

fn is_dry_run(params: &Value) -> Result<bool, AxpError> {
    Ok(optional_bool(params, "dry_run")?.unwrap_or(false))
}

fn save_extension<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    rec: &ExtensionRecord,
    dry_run: bool,
) -> Result<(), AxpError> {
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_extension(rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(())
}

/// Dispatch Wave 5b `extensions`, `lifecycle`, `sync`, `media`, and `social` capabilities.
pub(super) async fn dispatch_ext_sync_life<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_extensions(state, name, params).await {
        return Some(res);
    }
    if let Some(res) = dispatch_lifecycle_sync(state, name, params).await {
        return Some(res);
    }
    dispatch_media_social(state, name, params).await
}

async fn dispatch_extensions<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    let res = match name {
        BROWSER_EXTENSIONS_LIST => ext_list(state, params),
        BROWSER_EXTENSIONS_INSPECT => ext_inspect(state, params),
        BROWSER_EXTENSIONS_DISCOVER => ext_discover(state, params),
        BROWSER_EXTENSIONS_INSTALL => ext_install(state, params),
        BROWSER_EXTENSIONS_CONFIGURE => ext_configure(state, params),
        BROWSER_EXTENSIONS_ENABLE => ext_set_enabled(state, name, params, true),
        BROWSER_EXTENSIONS_DISABLE => ext_set_enabled(state, name, params, false),
        BROWSER_EXTENSIONS_REMOVE => ext_remove(state, params),
        _ => return None,
    };
    Some(res)
}

fn ext_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_EXTENSIONS_LIST)?;
    let enabled_only = optional_bool(params, "enabled_only")?.unwrap_or(false);
    let query = optional_str(params, "query")?.map(str::to_ascii_lowercase);
    let all = state
        .daily_store()
        .store()
        .list_extensions()
        .map_err(store_err)?;
    let filtered: Vec<ExtensionRecord> = all
        .into_iter()
        .filter(|e| !enabled_only || e.enabled)
        .filter(|e| {
            query.as_ref().is_none_or(|q| {
                e.id.to_ascii_lowercase().contains(q) || e.name.to_ascii_lowercase().contains(q)
            })
        })
        .collect();
    let count = filtered.len();
    Ok(json!({ "extensions": filtered, "count": count }))
}

fn ext_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_EXTENSIONS_INSPECT)?;
    let rec = require_extension(state, required_str(params, "id")?)?;
    Ok(json!({ "extension": rec }))
}

fn ext_discover<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_EXTENSIONS_DISCOVER)?;
    let query = optional_str(params, "query")?.unwrap_or("");
    let limit = usize::try_from(optional_u64(params, "limit")?.unwrap_or(20)).unwrap_or(20);
    let q_lower = query.to_ascii_lowercase();
    let installed = state
        .daily_store()
        .store()
        .list_extensions()
        .map_err(store_err)?;
    let results: Vec<Value> = installed
        .into_iter()
        .filter(|e| {
            q_lower.is_empty()
                || e.id.to_ascii_lowercase().contains(&q_lower)
                || e.name.to_ascii_lowercase().contains(&q_lower)
        })
        .take(limit)
        .map(|e| json!({ "id": e.id, "name": e.name, "version": e.version, "installed": true }))
        .collect();
    let count = results.len();
    Ok(json!({ "query": query, "results": results, "count": count }))
}

fn ext_install<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_EXTENSIONS_INSTALL)?;
    let id = required_str(params, "id")?;
    let dry_run = is_dry_run(params)?;
    let config = match params.get("config") {
        None | Some(Value::Null) => json!({}),
        Some(v) => v.clone(),
    };
    let rec = ExtensionRecord {
        id: id.to_owned(),
        name: optional_str(params, "name")?.unwrap_or(id).to_owned(),
        version: optional_str(params, "version")?
            .unwrap_or("0.1.0")
            .to_owned(),
        enabled: optional_bool(params, "enabled")?.unwrap_or(true),
        permissions: optional_str_list(params, "permissions")?.unwrap_or_default(),
        config,
        installed_at_ms: now_ms(),
    };
    save_extension(state, &rec, dry_run)?;
    Ok(json!({ "installed": !dry_run, "dry_run": dry_run, "extension": rec }))
}

fn ext_configure<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_EXTENSIONS_CONFIGURE)?;
    let id = required_str(params, "id")?;
    let dry_run = is_dry_run(params)?;
    let mut rec = require_extension(state, id)?;
    let config = params.get("config").filter(|v| !v.is_null());
    let permissions = optional_str_list(params, "permissions")?;
    let changed = config.is_some() || permissions.is_some();
    if let Some(cfg) = config {
        if let (Some(dst), Some(src)) = (rec.config.as_object_mut(), cfg.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        } else {
            rec.config = cfg.clone();
        }
    }
    if let Some(perms) = permissions {
        rec.permissions = perms;
    }
    if changed {
        save_extension(state, &rec, dry_run)?;
    }
    Ok(json!({ "configured": changed && !dry_run, "dry_run": dry_run, "extension": rec }))
}

fn ext_set_enabled<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap_name: &str,
    params: &Value,
    enabled: bool,
) -> Result<Value, AxpError> {
    cap(state, cap_name)?;
    let id = required_str(params, "id")?;
    let dry_run = is_dry_run(params)?;
    let mut rec = require_extension(state, id)?;
    let changed = rec.enabled != enabled;
    rec.enabled = enabled;
    if changed {
        save_extension(state, &rec, dry_run)?;
    }
    Ok(json!({ "id": id, "enabled": enabled, "dry_run": dry_run, "extension": rec }))
}

fn ext_remove<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_EXTENSIONS_REMOVE)?;
    let id = required_str(params, "id")?;
    let dry_run = is_dry_run(params)?;
    let removed = if dry_run {
        state
            .daily_store()
            .store()
            .get_extension(id)
            .map_err(store_err)?
            .is_some()
    } else {
        let deleted = state
            .daily_store()
            .store()
            .delete_extension(id)
            .map_err(store_err)?;
        if deleted {
            state.daily_store().bump_revision();
        }
        deleted
    };
    Ok(json!({ "id": id, "removed": removed, "dry_run": dry_run }))
}

async fn dispatch_lifecycle_sync<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    let res = match name {
        BROWSER_LIFECYCLE_INSPECT_VERSION => lifecycle_inspect_version(state),
        BROWSER_LIFECYCLE_CHECK_UPDATE => lifecycle_check_update(state, params),
        BROWSER_LIFECYCLE_APPLY_UPDATE => lifecycle_apply_update(state, params),
        BROWSER_LIFECYCLE_RESTART => lifecycle_restart(state, params),
        BROWSER_LIFECYCLE_QUIT => lifecycle_quit(state, params),
        BROWSER_LIFECYCLE_MODE_ATTACH_HEADED => lifecycle_set_mode(state, name, params, "headed"),
        BROWSER_LIFECYCLE_MODE_DETACH_HEADLESS => {
            lifecycle_set_mode(state, name, params, "headless")
        }
        BROWSER_SYNC_STATUS => sync_status(state),
        BROWSER_SYNC_CONFIGURE => sync_configure(state, params),
        BROWSER_SYNC_TRIGGER_SYNC => sync_trigger(state, params),
        BROWSER_SYNC_RESOLVE_CONFLICT => sync_resolve_conflict(state, params),
        BROWSER_SYNC_PAUSE => sync_set_paused(state, name, params, true),
        BROWSER_SYNC_RESUME => sync_set_paused(state, name, params, false),
        _ => return None,
    };
    Some(res)
}

fn load_obj_setting<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    key: &str,
    default: Value,
) -> Result<Map<String, Value>, AxpError> {
    let val = get_setting_val(state, key)?.unwrap_or(default);
    match val {
        Value::Object(map) => Ok(map),
        _ => Ok(Map::new()),
    }
}

fn lifecycle_inspect_version<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_LIFECYCLE_INSPECT_VERSION)?;
    let obj = load_obj_setting(state, KEY_LIFECYCLE, default_lifecycle_state())?;
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "package": env!("CARGO_PKG_NAME"),
        "mode": obj.get("mode").cloned().unwrap_or_else(|| json!("headless")),
        "status": obj.get("status").cloned().unwrap_or_else(|| json!("running")),
        "update_available": obj.get("update_available").cloned().unwrap_or(Value::Bool(false)),
    }))
}

fn lifecycle_check_update<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_LIFECYCLE_CHECK_UPDATE)?;
    let channel = optional_str(params, "channel")?.unwrap_or("stable");
    let dry_run = is_dry_run(params)?;
    let mut obj = load_obj_setting(state, KEY_LIFECYCLE, default_lifecycle_state())?;
    let checked_at_ms = now_ms();
    obj.insert("channel".to_owned(), json!(channel));
    obj.insert("last_checked_at_ms".to_owned(), json!(checked_at_ms));
    let update_available = obj
        .get("update_available")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pending_version = obj.get("pending_version").cloned().unwrap_or(Value::Null);
    put_setting_val(
        state,
        KEY_LIFECYCLE,
        "lifecycle",
        Value::Object(obj),
        dry_run,
    )?;
    Ok(json!({
        "current_version": env!("CARGO_PKG_VERSION"),
        "channel": channel,
        "update_available": update_available,
        "pending_version": pending_version,
        "checked_at_ms": checked_at_ms,
        "dry_run": dry_run,
    }))
}

fn lifecycle_apply_update<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_LIFECYCLE_APPLY_UPDATE)?;
    let requested = optional_str(params, "version")?;
    let dry_run = is_dry_run(params)?;
    let mut obj = load_obj_setting(state, KEY_LIFECYCLE, default_lifecycle_state())?;
    let pending = obj
        .get("pending_version")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let target = requested.map(str::to_owned).or(pending);
    let applied = target.is_some();
    if let Some(version) = &target {
        obj.insert("update_available".to_owned(), json!(false));
        obj.insert("pending_version".to_owned(), Value::Null);
        obj.insert("last_applied_version".to_owned(), json!(version));
        obj.insert("status".to_owned(), json!("updated"));
        put_setting_val(
            state,
            KEY_LIFECYCLE,
            "lifecycle",
            Value::Object(obj),
            dry_run,
        )?;
    }
    Ok(json!({
        "applied": applied && !dry_run,
        "target_version": target,
        "dry_run": dry_run,
    }))
}

fn lifecycle_restart<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_LIFECYCLE_RESTART)?;
    let reason = optional_str(params, "reason")?;
    let dry_run = is_dry_run(params)?;
    let mut obj = load_obj_setting(state, KEY_LIFECYCLE, default_lifecycle_state())?;
    let ts = now_ms();
    obj.insert("last_restart_at_ms".to_owned(), json!(ts));
    obj.insert("status".to_owned(), json!("restart_requested"));
    if let Some(r) = reason {
        obj.insert("restart_reason".to_owned(), json!(r));
    }
    put_setting_val(
        state,
        KEY_LIFECYCLE,
        "lifecycle",
        Value::Object(obj),
        dry_run,
    )?;
    Ok(json!({
        "restarting": !dry_run,
        "requested_at_ms": ts,
        "reason": reason,
        "dry_run": dry_run,
    }))
}

fn lifecycle_quit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_LIFECYCLE_QUIT)?;
    let reason = optional_str(params, "reason")?;
    let force = optional_bool(params, "force")?.unwrap_or(false);
    let dry_run = is_dry_run(params)?;
    let mut obj = load_obj_setting(state, KEY_LIFECYCLE, default_lifecycle_state())?;
    obj.insert("quit_requested".to_owned(), json!(true));
    obj.insert("quit_force".to_owned(), json!(force));
    obj.insert("status".to_owned(), json!("quit_requested"));
    if let Some(r) = reason {
        obj.insert("quit_reason".to_owned(), json!(r));
    }
    put_setting_val(
        state,
        KEY_LIFECYCLE,
        "lifecycle",
        Value::Object(obj),
        dry_run,
    )?;
    Ok(json!({
        "quitting": !dry_run,
        "force": force,
        "reason": reason,
        "dry_run": dry_run,
    }))
}

fn lifecycle_set_mode<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap_name: &str,
    params: &Value,
    mode: &str,
) -> Result<Value, AxpError> {
    cap(state, cap_name)?;
    let dry_run = is_dry_run(params)?;
    let mut obj = load_obj_setting(state, KEY_LIFECYCLE, default_lifecycle_state())?;
    obj.insert("mode".to_owned(), json!(mode));
    if mode == "headed" {
        if let Some(display) = optional_str(params, "display")? {
            obj.insert("display".to_owned(), json!(display));
        }
    } else {
        obj.remove("display");
    }
    put_setting_val(
        state,
        KEY_LIFECYCLE,
        "lifecycle",
        Value::Object(obj),
        dry_run,
    )?;
    Ok(json!({ "mode": mode, "updated": !dry_run, "dry_run": dry_run }))
}

fn sync_status<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_SYNC_STATUS)?;
    let obj = load_obj_setting(state, KEY_SYNC, default_sync_state())?;
    let conflict_count = obj
        .get("conflicts")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    Ok(json!({ "sync": Value::Object(obj), "conflict_count": conflict_count }))
}

fn sync_configure<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_SYNC_CONFIGURE)?;
    let dry_run = is_dry_run(params)?;
    let mut obj = load_obj_setting(state, KEY_SYNC, default_sync_state())?;
    if let Some(enabled) = optional_bool(params, "enabled")? {
        obj.insert("enabled".to_owned(), json!(enabled));
    }
    if let Some(endpoint) = optional_str(params, "endpoint")? {
        obj.insert("endpoint".to_owned(), json!(endpoint));
    }
    if let Some(categories) = optional_str_list(params, "categories")? {
        obj.insert("categories".to_owned(), json!(categories));
    }
    let out = Value::Object(obj);
    put_setting_val(state, KEY_SYNC, "sync", out.clone(), dry_run)?;
    Ok(json!({ "configured": !dry_run, "dry_run": dry_run, "sync": out }))
}

fn sync_trigger<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_SYNC_TRIGGER_SYNC)?;
    let dry_run = is_dry_run(params)?;
    let mut obj = load_obj_setting(state, KEY_SYNC, default_sync_state())?;
    if obj.get("paused").and_then(Value::as_bool).unwrap_or(false) {
        return Ok(json!({ "synced": false, "reason": "paused", "dry_run": dry_run }));
    }
    let categories = optional_str_list(params, "categories")?;
    let ts = now_ms();
    let count = obj.get("sync_count").and_then(Value::as_u64).unwrap_or(0) + 1;
    obj.insert("last_sync_at_ms".to_owned(), json!(ts));
    obj.insert("sync_count".to_owned(), json!(count));
    if let Some(cats) = &categories {
        obj.insert("last_sync_categories".to_owned(), json!(cats));
    }
    put_setting_val(state, KEY_SYNC, "sync", Value::Object(obj), dry_run)?;
    Ok(json!({
        "synced": !dry_run,
        "sync_count": count,
        "synced_at_ms": ts,
        "categories": categories,
        "dry_run": dry_run,
    }))
}

fn sync_resolve_conflict<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_SYNC_RESOLVE_CONFLICT)?;
    let conflict_id = required_str(params, "conflict_id")?;
    let strategy = optional_str(params, "strategy")?.unwrap_or("keep_local");
    let dry_run = is_dry_run(params)?;
    let mut obj = load_obj_setting(state, KEY_SYNC, default_sync_state())?;
    let mut resolved = false;
    if let Some(arr) = obj.get_mut("conflicts").and_then(Value::as_array_mut) {
        let before = arr.len();
        arr.retain(|item| item.get("id").and_then(Value::as_str) != Some(conflict_id));
        resolved = arr.len() < before;
    }
    if resolved {
        obj.insert(
            "last_resolution".to_owned(),
            json!({ "conflict_id": conflict_id, "strategy": strategy, "resolved_at_ms": now_ms() }),
        );
        put_setting_val(state, KEY_SYNC, "sync", Value::Object(obj), dry_run)?;
    }
    Ok(json!({
        "conflict_id": conflict_id,
        "strategy": strategy,
        "resolved": resolved && !dry_run,
        "dry_run": dry_run,
    }))
}

fn sync_set_paused<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap_name: &str,
    params: &Value,
    paused: bool,
) -> Result<Value, AxpError> {
    cap(state, cap_name)?;
    let dry_run = is_dry_run(params)?;
    let mut obj = load_obj_setting(state, KEY_SYNC, default_sync_state())?;
    obj.insert("paused".to_owned(), json!(paused));
    put_setting_val(state, KEY_SYNC, "sync", Value::Object(obj), dry_run)?;
    Ok(json!({ "paused": paused, "updated": !dry_run, "dry_run": dry_run }))
}

async fn dispatch_media_social<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    let res = match name {
        BROWSER_MEDIA_AUDIO_CAPTURE_START => media_start(state, name, params, "audio_capture"),
        BROWSER_MEDIA_AUDIO_CAPTURE_STOP => media_stop(state, name, params),
        BROWSER_MEDIA_STREAM_START => media_start(state, name, params, "stream"),
        BROWSER_MEDIA_STREAM_STOP => media_stop(state, name, params),
        BROWSER_SOCIAL_SUBMIT => social_submit(state, params),
        _ => return None,
    };
    Some(res)
}

fn media_start<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap_name: &str,
    params: &Value,
    kind: &str,
) -> Result<Value, AxpError> {
    cap(state, cap_name)?;
    let dry_run = is_dry_run(params)?;
    let mut streams = load_obj_setting(state, KEY_MEDIA_STREAMS, json!({}))?;
    let ts = now_ms();
    let session_id = format!("{kind}-{ts}-{}", streams.len() + 1);
    let entry = json!({
        "session_id": session_id,
        "kind": kind,
        "status": "active",
        "tab_id": optional_str(params, "tab_id")?,
        "source": optional_str(params, "source")?,
        "media_type": optional_str(params, "media_type")?,
        "sample_rate": optional_u64(params, "sample_rate")?,
        "bitrate_kbps": optional_u64(params, "bitrate_kbps")?,
        "started_at_ms": ts,
    });
    streams.insert(session_id.clone(), entry.clone());
    put_setting_val(
        state,
        KEY_MEDIA_STREAMS,
        "media",
        Value::Object(streams),
        dry_run,
    )?;
    Ok(json!({ "started": !dry_run, "dry_run": dry_run, "session": entry }))
}

fn media_stop<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap_name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, cap_name)?;
    let session_id = required_str(params, "session_id")?;
    let dry_run = is_dry_run(params)?;
    let mut streams = load_obj_setting(state, KEY_MEDIA_STREAMS, json!({}))?;
    let Some(entry) = streams.get_mut(session_id).and_then(Value::as_object_mut) else {
        return Err(AxpError::ExecutionFailed {
            reason: format!("media session not found: {session_id}"),
        });
    };
    entry.insert("status".to_owned(), json!("stopped"));
    entry.insert("stopped_at_ms".to_owned(), json!(now_ms()));
    let snapshot = Value::Object(entry.clone());
    put_setting_val(
        state,
        KEY_MEDIA_STREAMS,
        "media",
        Value::Object(streams),
        dry_run,
    )?;
    Ok(json!({ "stopped": !dry_run, "dry_run": dry_run, "session": snapshot }))
}

fn social_submit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    cap(state, BROWSER_SOCIAL_SUBMIT)?;
    let platform = required_str(params, "platform")?;
    let content = required_str(params, "content")?;
    let url = optional_str(params, "url")?;
    let dry_run = is_dry_run(params)?;
    let mut list = match get_setting_val(state, KEY_SOCIAL_SUBMISSIONS)? {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    };
    let ts = now_ms();
    let entry = json!({
        "id": format!("social-{ts}-{}", list.len() + 1),
        "platform": platform,
        "content": content,
        "url": url,
        "submitted_at_ms": ts,
    });
    list.push(entry.clone());
    put_setting_val(
        state,
        KEY_SOCIAL_SUBMISSIONS,
        "social",
        Value::Array(list),
        dry_run,
    )?;
    Ok(json!({ "submitted": !dry_run, "dry_run": dry_run, "submission": entry }))
}
