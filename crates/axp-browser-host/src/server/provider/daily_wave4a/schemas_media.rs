//! Schema registration for Wave 4a `browser.media.*` capabilities (27 ops).

use std::future::Future;
use std::sync::Arc;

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
use axp_core::{Error as AxpError, InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave4a::media;
use crate::server::state::BrowserServerState;

struct CapSpec {
    name: &'static str,
    desc: &'static str,
    sig: &'static str,
    schema: Value,
    ann: CapabilityAnnotations,
}

fn read_only() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
        .with_read_only(true)
        .with_idempotent(true)
}

fn mutating() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
}

fn obj_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn empty_schema() -> Value {
    obj_schema(json!({}), &[])
}

fn tab_dry_schema() -> Value {
    obj_schema(
        json!({ "tab_id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
        &[],
    )
}

fn tab_read_schema() -> Value {
    obj_schema(json!({ "tab_id": { "type": "string" } }), &[])
}

fn device_select_schema() -> Value {
    obj_schema(
        json!({
            "tab_id": { "type": "string" },
            "device_id": { "type": "string" },
            "dry_run": { "type": "boolean" },
        }),
        &[],
    )
}

fn reg<A, F, Fut>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
    spec: CapSpec,
    handler: F,
) -> InProcessProviderBuilder
where
    A: EngineAdapter + 'static,
    F: Fn(Arc<BrowserServerState<A>>, Value) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value, AxpError>> + Send + 'static,
{
    let state = Arc::clone(state);
    builder.capability_with_meta(
        spec.name,
        spec.desc,
        spec.sig,
        spec.schema,
        None,
        Some(spec.ann),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            let res = handler(state, params.clone());
            Box::pin(async move { res.await.and_then(|v| InProcessOutput::json(&v)) })
        },
    )
}

fn reg_media<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
    spec: CapSpec,
) -> InProcessProviderBuilder {
    let cap_name = spec.name;
    reg(builder, state, spec, move |st, params| async move {
        match media::dispatch_media(&st, cap_name, &params).await {
            Some(res) => res,
            None => Err(AxpError::CapabilityNotFound {
                name: cap_name.to_string(),
            }),
        }
    })
}

/// Register all 27 `browser.media.*` capability schemas.
pub(super) fn register_media_schemas<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_playback_core(builder, state);
    let builder = register_playback_pip(builder, state);
    register_devices_and_hub(builder, state)
}

fn register_playback_core<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let specs = [
        CapSpec {
            name: BROWSER_MEDIA_LIST,
            desc: "List active audio and video media elements across tabs.",
            sig: "() -> { items, count }",
            schema: empty_schema(),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_MEDIA_PLAY,
            desc: "Start or resume media playback.",
            sig: "(tab_id?, dry_run?) -> { tab_id, action, state }",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_PAUSE,
            desc: "Pause media playback.",
            sig: "(tab_id?, dry_run?) -> { tab_id, action, state }",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_SEEK,
            desc: "Seek media playback to a specified timestamp.",
            sig: "(tab_id?, position_secs?, dry_run?) -> { tab_id, position_secs }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "position_secs": { "type": "number" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_SET_VOLUME,
            desc: "Adjust the volume level of a media element.",
            sig: "(tab_id?, volume?, dry_run?) -> { tab_id, volume }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "volume": { "type": "number" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_MUTE,
            desc: "Mute a media element.",
            sig: "(tab_id?, dry_run?) -> { tab_id, muted }",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_UNMUTE,
            desc: "Unmute a media element.",
            sig: "(tab_id?, dry_run?) -> { tab_id, muted }",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_SET_PLAYBACK_RATE,
            desc: "Set the playback speed multiplier for a media element.",
            sig: "(tab_id?, rate?, dry_run?) -> { tab_id, playback_rate }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "rate": { "type": "number" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    ];
    specs
        .into_iter()
        .fold(builder, |b, s| reg_media(b, state, s))
}

fn register_playback_pip<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let specs = [
        CapSpec {
            name: BROWSER_MEDIA_TOGGLE_CAPTIONS,
            desc: "Toggle closed captions or subtitles on or off.",
            sig: "(tab_id?, enabled?, dry_run?) -> { tab_id, captions_enabled }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "enabled": { "type": "boolean" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_SELECT_CAPTION_TRACK,
            desc: "Select a specific caption or subtitle language track.",
            sig: "(tab_id?, track?, dry_run?) -> { tab_id, caption_track }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "track": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_FULLSCREEN,
            desc: "Toggle fullscreen playback for a video element.",
            sig: "(tab_id?, enabled?, dry_run?) -> { tab_id, fullscreen }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "enabled": { "type": "boolean" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_PIP_ENTER,
            desc: "Enter picture-in-picture mode for a video element.",
            sig: "(tab_id?, dry_run?) -> { tab_id, pip_active }",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_PIP_EXIT,
            desc: "Exit picture-in-picture mode and return playback to its tab.",
            sig: "(tab_id?, dry_run?) -> { tab_id, pip_active }",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_PIP_MOVE,
            desc: "Move or reposition an active picture-in-picture window.",
            sig: "(tab_id?, x?, y?, dry_run?) -> { tab_id, pip_active, x, y }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "x": { "type": "number" },
                    "y": { "type": "number" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    ];
    specs
        .into_iter()
        .fold(builder, |b, s| reg_media(b, state, s))
}

fn register_devices_and_hub<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_devices(builder, state);
    register_cast_and_hub(builder, state)
}

fn register_devices<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let specs = [
        CapSpec {
            name: BROWSER_MEDIA_DEVICES_LIST,
            desc: "List available camera, microphone, and audio output devices.",
            sig: "() -> { audio_outputs, cameras, microphones }",
            schema: empty_schema(),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_MEDIA_SELECT_AUDIO_OUTPUT,
            desc: "Select the active speaker or audio output device.",
            sig: "(tab_id?, device_id?, dry_run?) -> { tab_id, device_id }",
            schema: device_select_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_SELECT_CAMERA,
            desc: "Select a camera device for video capture.",
            sig: "(tab_id?, device_id?, dry_run?) -> { tab_id, device_id }",
            schema: device_select_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_SELECT_MICROPHONE,
            desc: "Select a microphone device for audio capture.",
            sig: "(tab_id?, device_id?, dry_run?) -> { tab_id, device_id }",
            schema: device_select_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_DISPLAY_MEDIA_LIST_SOURCES,
            desc: "List screen, window, and tab sources for display sharing.",
            sig: "() -> { sources }",
            schema: empty_schema(),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_MEDIA_DISPLAY_MEDIA_SHARE,
            desc: "Share a screen, window, or tab with an origin.",
            sig: "(tab_id?, dry_run?) -> { tab_id, display_sharing }",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_DISPLAY_MEDIA_STOP,
            desc: "Stop an active screen, window, or tab sharing session.",
            sig: "(tab_id?, dry_run?) -> { tab_id, display_sharing }",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
    ];
    specs
        .into_iter()
        .fold(builder, |b, s| reg_media(b, state, s))
}

fn register_cast_and_hub<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let specs = [
        CapSpec {
            name: BROWSER_MEDIA_CAST_LIST_TARGETS,
            desc: "List available Cast and AirPlay receiver targets.",
            sig: "() -> { targets }",
            schema: empty_schema(),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_MEDIA_CAST_START,
            desc: "Start a Cast or AirPlay session to a receiver target.",
            sig: "(tab_id?, target_id?, dry_run?) -> { tab_id, cast_target }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "target_id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_CAST_STOP,
            desc: "Stop an active Cast or AirPlay session.",
            sig: "(tab_id?, dry_run?) -> { tab_id, cast_target }",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_GLOBAL_HUB_LIST,
            desc: "List active media sessions in the global media hub.",
            sig: "() -> { sessions, count }",
            schema: empty_schema(),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_MEDIA_GLOBAL_HUB_CONTROL,
            desc: "Control playback actions in the global media hub.",
            sig: "(tab_id?, action?, dry_run?) -> { tab_id, action, state }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "action": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_DRM_STATUS,
            desc: "Inspect DRM and Encrypted Media Extensions readiness.",
            sig: "(tab_id?) -> { tab_id, eme_available, key_systems }",
            schema: tab_read_schema(),
            ann: read_only(),
        },
    ];
    specs
        .into_iter()
        .fold(builder, |b, s| reg_media(b, state, s))
}
