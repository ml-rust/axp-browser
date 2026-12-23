//! Schema registration for Wave 5b `extensions` (8), `lifecycle` (7), `sync` (6),
//! `media` (4), and `social` (1) capabilities (26 total).

use std::sync::Arc;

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
use axp_core::{InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave5b::ext_sync_life;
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

fn reg_cap<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
    spec: CapSpec,
) -> InProcessProviderBuilder {
    let st = Arc::clone(state);
    let name = spec.name;
    builder.capability_with_meta(
        name,
        spec.desc,
        spec.sig,
        spec.schema,
        None,
        Some(spec.ann),
        move |params, _ctx| {
            let st = Arc::clone(&st);
            let params = params.clone();
            Box::pin(async move {
                let res = ext_sync_life::dispatch_ext_sync_life(&st, name, &params)
                    .await
                    .unwrap_or_else(|| {
                        Err(axp_core::Error::ExecutionFailed {
                            reason: format!("unhandled capability: {name}"),
                        })
                    });
                res.and_then(|v| InProcessOutput::json(&v))
            })
        },
    )
}

fn reg_all<A: EngineAdapter + 'static>(
    mut builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
    specs: Vec<CapSpec>,
) -> InProcessProviderBuilder {
    for spec in specs {
        builder = reg_cap(builder, state, spec);
    }
    builder
}

fn extension_specs_a() -> Vec<CapSpec> {
    vec![
        CapSpec {
            name: BROWSER_EXTENSIONS_LIST,
            desc: "List installed browser extensions with optional filtering.",
            sig: "browser.extensions.list(enabled_only?, query?)",
            schema: obj_schema(
                json!({
                    "enabled_only": { "type": "boolean" },
                    "query": { "type": "string" },
                }),
                &[],
            ),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_EXTENSIONS_INSPECT,
            desc: "Inspect metadata, permissions, and configuration of an extension.",
            sig: "browser.extensions.inspect(id)",
            schema: obj_schema(json!({ "id": { "type": "string" } }), &["id"]),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_EXTENSIONS_DISCOVER,
            desc: "Discover available extensions matching an optional search query.",
            sig: "browser.extensions.discover(query?, limit?)",
            schema: obj_schema(
                json!({
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1 },
                }),
                &[],
            ),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_EXTENSIONS_INSTALL,
            desc: "Install a browser extension record with optional metadata and config.",
            sig: "browser.extensions.install(id, name?, version?, permissions?, config?, enabled?, dry_run?)",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "name": { "type": "string" },
                    "version": { "type": "string" },
                    "permissions": { "type": "array", "items": { "type": "string" } },
                    "config": { "type": "object" },
                    "enabled": { "type": "boolean" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id"],
            ),
            ann: mutating(),
        },
    ]
}

fn extension_specs_b() -> Vec<CapSpec> {
    vec![
        CapSpec {
            name: BROWSER_EXTENSIONS_CONFIGURE,
            desc: "Update configuration or permissions for an installed extension.",
            sig: "browser.extensions.configure(id, config?, permissions?, dry_run?)",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "config": { "type": "object" },
                    "permissions": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean" },
                }),
                &["id"],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_EXTENSIONS_ENABLE,
            desc: "Enable an installed browser extension.",
            sig: "browser.extensions.enable(id, dry_run?)",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_EXTENSIONS_DISABLE,
            desc: "Disable an installed browser extension.",
            sig: "browser.extensions.disable(id, dry_run?)",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_EXTENSIONS_REMOVE,
            desc: "Remove an installed browser extension record.",
            sig: "browser.extensions.remove(id, dry_run?)",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
    ]
}

fn lifecycle_specs_a() -> Vec<CapSpec> {
    vec![
        CapSpec {
            name: BROWSER_LIFECYCLE_INSPECT_VERSION,
            desc: "Inspect the running browser version, package, mode, and status.",
            sig: "browser.lifecycle.inspect_version()",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_LIFECYCLE_CHECK_UPDATE,
            desc: "Check whether a browser update is available on a channel.",
            sig: "browser.lifecycle.check_update(channel?, dry_run?)",
            schema: obj_schema(
                json!({
                    "channel": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_LIFECYCLE_APPLY_UPDATE,
            desc: "Apply a staged or requested browser update.",
            sig: "browser.lifecycle.apply_update(version?, dry_run?)",
            schema: obj_schema(
                json!({
                    "version": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_LIFECYCLE_RESTART,
            desc: "Request a restart of the browser process.",
            sig: "browser.lifecycle.restart(reason?, dry_run?)",
            schema: obj_schema(
                json!({
                    "reason": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    ]
}

fn lifecycle_specs_b() -> Vec<CapSpec> {
    vec![
        CapSpec {
            name: BROWSER_LIFECYCLE_QUIT,
            desc: "Request a graceful or forced quit of the browser process.",
            sig: "browser.lifecycle.quit(reason?, force?, dry_run?)",
            schema: obj_schema(
                json!({
                    "reason": { "type": "string" },
                    "force": { "type": "boolean" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_LIFECYCLE_MODE_ATTACH_HEADED,
            desc: "Attach a headed UI window mode to the current browser session.",
            sig: "browser.lifecycle.mode_attach_headed(display?, dry_run?)",
            schema: obj_schema(
                json!({
                    "display": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_LIFECYCLE_MODE_DETACH_HEADLESS,
            desc: "Detach into headless mode for the current browser session.",
            sig: "browser.lifecycle.mode_detach_headless(dry_run?)",
            schema: obj_schema(json!({ "dry_run": { "type": "boolean" } }), &[]),
            ann: mutating(),
        },
    ]
}

fn sync_specs_a() -> Vec<CapSpec> {
    vec![
        CapSpec {
            name: BROWSER_SYNC_STATUS,
            desc: "Read the current browser sync status and conflict summary.",
            sig: "browser.sync.status()",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_SYNC_CONFIGURE,
            desc: "Configure browser sync enablement, endpoint, and categories.",
            sig: "browser.sync.configure(enabled?, endpoint?, categories?, dry_run?)",
            schema: obj_schema(
                json!({
                    "enabled": { "type": "boolean" },
                    "endpoint": { "type": "string" },
                    "categories": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_SYNC_TRIGGER_SYNC,
            desc: "Trigger an immediate browser sync cycle.",
            sig: "browser.sync.trigger_sync(categories?, dry_run?)",
            schema: obj_schema(
                json!({
                    "categories": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    ]
}

fn sync_specs_b() -> Vec<CapSpec> {
    vec![
        CapSpec {
            name: BROWSER_SYNC_RESOLVE_CONFLICT,
            desc: "Resolve a browser sync conflict using a chosen strategy.",
            sig: "browser.sync.resolve_conflict(conflict_id, strategy?, dry_run?)",
            schema: obj_schema(
                json!({
                    "conflict_id": { "type": "string" },
                    "strategy": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["conflict_id"],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_SYNC_PAUSE,
            desc: "Pause background browser synchronization.",
            sig: "browser.sync.pause(dry_run?)",
            schema: obj_schema(json!({ "dry_run": { "type": "boolean" } }), &[]),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_SYNC_RESUME,
            desc: "Resume background browser synchronization.",
            sig: "browser.sync.resume(dry_run?)",
            schema: obj_schema(json!({ "dry_run": { "type": "boolean" } }), &[]),
            ann: mutating(),
        },
    ]
}

fn media_social_specs() -> Vec<CapSpec> {
    vec![
        CapSpec {
            name: BROWSER_MEDIA_AUDIO_CAPTURE_START,
            desc: "Start capturing audio from a tab or input source.",
            sig: "browser.media.audio_capture_start(tab_id?, source?, sample_rate?, dry_run?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "source": { "type": "string" },
                    "sample_rate": { "type": "integer", "minimum": 1 },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_AUDIO_CAPTURE_STOP,
            desc: "Stop an active audio capture session.",
            sig: "browser.media.audio_capture_stop(session_id, dry_run?)",
            schema: obj_schema(
                json!({ "session_id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["session_id"],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_STREAM_START,
            desc: "Start a media stream session for a tab.",
            sig: "browser.media.stream_start(tab_id?, media_type?, bitrate_kbps?, dry_run?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "media_type": { "type": "string" },
                    "bitrate_kbps": { "type": "integer", "minimum": 1 },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_MEDIA_STREAM_STOP,
            desc: "Stop an active media stream session.",
            sig: "browser.media.stream_stop(session_id, dry_run?)",
            schema: obj_schema(
                json!({ "session_id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["session_id"],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_SOCIAL_SUBMIT,
            desc: "Submit a social share or post action from the browser UI.",
            sig: "browser.social.submit(platform, content, url?, dry_run?)",
            schema: obj_schema(
                json!({
                    "platform": { "type": "string" },
                    "content": { "type": "string" },
                    "url": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["platform", "content"],
            ),
            ann: mutating(),
        },
    ]
}

/// Register all 26 `extensions`, `lifecycle`, `sync`, `media`, and `social` capabilities.
pub(super) fn register_wave5b_schemas_b<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = reg_all(builder, state, extension_specs_a());
    let builder = reg_all(builder, state, extension_specs_b());
    let builder = reg_all(builder, state, lifecycle_specs_a());
    let builder = reg_all(builder, state, lifecycle_specs_b());
    let builder = reg_all(builder, state, sync_specs_a());
    let builder = reg_all(builder, state, sync_specs_b());
    reg_all(builder, state, media_social_specs())
}
