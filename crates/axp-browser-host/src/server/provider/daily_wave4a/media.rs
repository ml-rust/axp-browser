//! Wave 4a `browser.media.*` capability handlers (27 operations).

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_MEDIA_CAST_LIST_TARGETS, BROWSER_MEDIA_CAST_START, BROWSER_MEDIA_CAST_STOP,
    BROWSER_MEDIA_DEVICES_LIST, BROWSER_MEDIA_DISPLAY_MEDIA_LIST_SOURCES,
    BROWSER_MEDIA_DISPLAY_MEDIA_SHARE, BROWSER_MEDIA_DISPLAY_MEDIA_STOP, BROWSER_MEDIA_DRM_STATUS,
    BROWSER_MEDIA_FULLSCREEN, BROWSER_MEDIA_GLOBAL_HUB_CONTROL, BROWSER_MEDIA_GLOBAL_HUB_LIST,
    BROWSER_MEDIA_LIST, BROWSER_MEDIA_MUTE, BROWSER_MEDIA_PAUSE, BROWSER_MEDIA_PIP_ENTER,
    BROWSER_MEDIA_PIP_EXIT, BROWSER_MEDIA_PIP_MOVE, BROWSER_MEDIA_PLAY, BROWSER_MEDIA_SEEK,
    BROWSER_MEDIA_SELECT_AUDIO_OUTPUT, BROWSER_MEDIA_SELECT_CAMERA,
    BROWSER_MEDIA_SELECT_CAPTION_TRACK, BROWSER_MEDIA_SELECT_MICROPHONE,
    BROWSER_MEDIA_SET_PLAYBACK_RATE, BROWSER_MEDIA_SET_VOLUME, BROWSER_MEDIA_TOGGLE_CAPTIONS,
    BROWSER_MEDIA_UNMUTE,
};
use axp_browser_store::MediaStateRecord;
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

fn tab_id_param(params: &Value) -> Result<String, AxpError> {
    if let Some(s) = optional_str(params, "tab_id")? {
        return Ok(s.to_owned());
    }
    if let Some(v) = params.get("tab_id").and_then(Value::as_u64) {
        return Ok(v.to_string());
    }
    Ok("default".to_string())
}

fn optional_f64(params: &Value, key: &str) -> Result<Option<f64>, AxpError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .map(Some)
            .ok_or_else(|| invalid_params(format!("parameter '{key}' must be a number"))),
    }
}

fn load_media<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: &str,
) -> Result<MediaStateRecord, AxpError> {
    Ok(state
        .daily_store()
        .store()
        .get_media_state(tab_id)
        .map_err(store_err)?
        .unwrap_or_else(|| MediaStateRecord {
            tab_id: tab_id.to_string(),
            updated_at_ms: now_ms(),
            ..MediaStateRecord::default()
        }))
}

fn save_media<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    rec: &mut MediaStateRecord,
    dry_run: bool,
) -> Result<(), AxpError> {
    rec.updated_at_ms = now_ms();
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_media_state(rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(())
}

/// Dispatch all 27 `browser.media.*` capabilities.
pub(super) async fn dispatch_media<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_media_playback(state, name, params) {
        return Some(res);
    }
    dispatch_media_devices(state, name, params)
}

fn dispatch_media_playback<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_MEDIA_LIST => Some(handle_media_list(state, name)),
        BROWSER_MEDIA_PLAY => Some(handle_media_action(state, name, params, "play")),
        BROWSER_MEDIA_PAUSE => Some(handle_media_action(state, name, params, "pause")),
        BROWSER_MEDIA_SEEK => Some(handle_media_seek(state, name, params)),
        BROWSER_MEDIA_SET_VOLUME => Some(handle_media_set_volume(state, name, params)),
        BROWSER_MEDIA_MUTE => Some(handle_media_set_muted(state, name, params, true)),
        BROWSER_MEDIA_UNMUTE => Some(handle_media_set_muted(state, name, params, false)),
        BROWSER_MEDIA_SET_PLAYBACK_RATE => Some(handle_media_playback_rate(state, name, params)),
        BROWSER_MEDIA_TOGGLE_CAPTIONS => Some(handle_media_toggle_captions(state, name, params)),
        BROWSER_MEDIA_SELECT_CAPTION_TRACK => {
            Some(handle_media_select_caption_track(state, name, params))
        }
        BROWSER_MEDIA_FULLSCREEN => Some(handle_media_fullscreen(state, name, params)),
        BROWSER_MEDIA_PIP_ENTER => Some(handle_media_pip(state, name, params, true)),
        BROWSER_MEDIA_PIP_EXIT => Some(handle_media_pip(state, name, params, false)),
        BROWSER_MEDIA_PIP_MOVE => Some(handle_media_pip_move(state, name, params)),
        _ => None,
    }
}

fn dispatch_media_devices<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_MEDIA_DEVICES_LIST => Some(handle_devices_list(state, name)),
        BROWSER_MEDIA_SELECT_AUDIO_OUTPUT => {
            Some(handle_select_device(state, name, params, "audio_output"))
        }
        BROWSER_MEDIA_SELECT_CAMERA => Some(handle_select_device(state, name, params, "camera")),
        BROWSER_MEDIA_SELECT_MICROPHONE => {
            Some(handle_select_device(state, name, params, "microphone"))
        }
        BROWSER_MEDIA_DISPLAY_MEDIA_LIST_SOURCES => Some(handle_display_list_sources(state, name)),
        BROWSER_MEDIA_DISPLAY_MEDIA_SHARE => Some(handle_display_share(state, name, params, true)),
        BROWSER_MEDIA_DISPLAY_MEDIA_STOP => Some(handle_display_share(state, name, params, false)),
        BROWSER_MEDIA_CAST_LIST_TARGETS => Some(handle_cast_list_targets(state, name)),
        BROWSER_MEDIA_CAST_START => Some(handle_cast_start(state, name, params)),
        BROWSER_MEDIA_CAST_STOP => Some(handle_cast_stop(state, name, params)),
        BROWSER_MEDIA_GLOBAL_HUB_LIST => Some(handle_global_hub_list(state, name)),
        BROWSER_MEDIA_GLOBAL_HUB_CONTROL => Some(handle_global_hub_control(state, name, params)),
        BROWSER_MEDIA_DRM_STATUS => Some(handle_drm_status(state, name, params)),
        _ => None,
    }
}

fn handle_media_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let items = state
        .daily_store()
        .store()
        .list_media_states()
        .map_err(store_err)?;
    Ok(json!({ "items": items, "count": items.len() }))
}

fn handle_media_action<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
    action: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    save_media(state, &mut rec, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "action": action, "dry_run": dry_run, "state": rec }))
}

fn handle_media_seek<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let position_secs = optional_f64(params, "position_secs")?.unwrap_or(0.0);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    save_media(state, &mut rec, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "position_secs": position_secs, "dry_run": dry_run }))
}

fn handle_media_set_volume<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let volume = optional_f64(params, "volume")?
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    rec.volume = volume;
    save_media(state, &mut rec, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "volume": rec.volume, "dry_run": dry_run }))
}

fn handle_media_set_muted<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
    muted: bool,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    rec.muted = muted;
    save_media(state, &mut rec, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "muted": rec.muted, "dry_run": dry_run }))
}

fn handle_media_playback_rate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let rate = optional_f64(params, "rate")?
        .unwrap_or(1.0)
        .clamp(0.1, 16.0);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    rec.playback_rate = rate;
    save_media(state, &mut rec, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "playback_rate": rec.playback_rate, "dry_run": dry_run }))
}

fn handle_media_toggle_captions<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    rec.captions_enabled = optional_bool(params, "enabled")?.unwrap_or(!rec.captions_enabled);
    save_media(state, &mut rec, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "captions_enabled": rec.captions_enabled, "dry_run": dry_run }))
}

fn handle_media_select_caption_track<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let track = optional_str(params, "track")?.map(str::to_owned);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    rec.caption_track = track.clone();
    rec.captions_enabled = track.is_some();
    save_media(state, &mut rec, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "caption_track": rec.caption_track, "dry_run": dry_run }))
}

fn handle_media_fullscreen<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    rec.fullscreen = optional_bool(params, "enabled")?.unwrap_or(!rec.fullscreen);
    save_media(state, &mut rec, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "fullscreen": rec.fullscreen, "dry_run": dry_run }))
}

fn handle_media_pip<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
    active: bool,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    rec.pip_active = active;
    save_media(state, &mut rec, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "pip_active": rec.pip_active, "dry_run": dry_run }))
}

fn handle_media_pip_move<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let x = optional_f64(params, "x")?.unwrap_or(0.0);
    let y = optional_f64(params, "y")?.unwrap_or(0.0);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    save_media(state, &mut rec, dry_run)?;
    Ok(
        json!({ "tab_id": tab_id, "pip_active": rec.pip_active, "x": x, "y": y, "dry_run": dry_run }),
    )
}

fn handle_devices_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    Ok(json!({ "audio_outputs": [], "cameras": [], "microphones": [] }))
}

fn handle_select_device<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
    kind: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let device_id = optional_str(params, "device_id")?.map(str::to_owned);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    match kind {
        "audio_output" => rec.audio_output_device = device_id.clone(),
        "camera" => rec.camera_device = device_id.clone(),
        _ => rec.microphone_device = device_id.clone(),
    }
    save_media(state, &mut rec, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "kind": kind, "device_id": device_id, "dry_run": dry_run }))
}

fn handle_display_list_sources<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    Ok(json!({ "sources": [] }))
}

fn handle_display_share<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
    sharing: bool,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    rec.display_sharing = sharing;
    save_media(state, &mut rec, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "display_sharing": rec.display_sharing, "dry_run": dry_run }))
}

fn handle_cast_list_targets<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    Ok(json!({ "targets": [] }))
}

fn handle_cast_start<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let target = optional_str(params, "target_id")?.map(str::to_owned);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    rec.cast_target = target.clone();
    save_media(state, &mut rec, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "cast_target": rec.cast_target, "dry_run": dry_run }))
}

fn handle_cast_stop<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    rec.cast_target = None;
    save_media(state, &mut rec, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "cast_target": Value::Null, "dry_run": dry_run }))
}

fn handle_global_hub_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let items = state
        .daily_store()
        .store()
        .list_media_states()
        .map_err(store_err)?;
    Ok(json!({ "sessions": items, "count": items.len() }))
}

fn handle_global_hub_control<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let action = optional_str(params, "action")?.unwrap_or("play");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_media(state, &tab_id)?;
    if action == "mute" {
        rec.muted = true;
    } else if action == "unmute" {
        rec.muted = false;
    }
    save_media(state, &mut rec, dry_run)?;
    Ok(json!({ "tab_id": tab_id, "action": action, "dry_run": dry_run, "state": rec }))
}

fn handle_drm_status<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    Ok(json!({ "tab_id": tab_id, "eme_available": true, "key_systems": [] }))
}
