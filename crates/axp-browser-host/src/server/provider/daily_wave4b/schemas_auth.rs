//! Schema registration for Wave 4b `browser.auth.*` capabilities (18 ops).

use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_AUTH_AUTH_PROMPT_CANCEL, BROWSER_AUTH_AUTH_PROMPT_INSPECT,
    BROWSER_AUTH_AUTH_PROMPT_SUBMIT, BROWSER_AUTH_CLIENT_CERT_LIST,
    BROWSER_AUTH_CLIENT_CERT_SELECT, BROWSER_AUTH_CONTAINER_ASSIGN, BROWSER_AUTH_CONTAINER_CREATE,
    BROWSER_AUTH_CONTAINER_DELETE, BROWSER_AUTH_CONTAINER_LIST, BROWSER_AUTH_OAUTH_POPUP_CANCEL,
    BROWSER_AUTH_OAUTH_POPUP_FOCUS, BROWSER_AUTH_OAUTH_POPUP_INSPECT,
    BROWSER_AUTH_OAUTH_POPUP_LIST, BROWSER_AUTH_PASSKEY_CREATE, BROWSER_AUTH_PASSKEY_DELETE,
    BROWSER_AUTH_PASSKEY_LIST, BROWSER_AUTH_PASSKEY_RENAME, BROWSER_AUTH_SITE_SESSION_RESET,
};
use axp_core::{InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave4b::auth;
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

fn reg<A: EngineAdapter + 'static>(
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
                let res = auth::dispatch_auth(&st, name, &params)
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

/// Register all 18 `browser.auth.*` capabilities on `builder`.
pub(super) fn register_auth_schemas<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_prompts_and_oauth(builder, state);
    let builder = register_passkeys(builder, state);
    register_certs_and_containers(builder, state)
}

fn register_prompts_and_oauth<A: EngineAdapter + 'static>(
    mut b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_AUTH_PROMPT_INSPECT,
            desc: "Inspect an active HTTP authentication prompt for a tab.",
            sig: "auth_prompt_inspect(tab_id?)",
            schema: obj_schema(json!({ "tab_id": { "type": "string" } }), &[]),
            ann: read_only(),
        },
    );
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_AUTH_PROMPT_SUBMIT,
            desc: "Submit credentials to an active HTTP authentication prompt.",
            sig: "auth_prompt_submit(tab_id?, username?, password?, dry_run?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "username": { "type": "string" },
                    "password": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    );
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_AUTH_PROMPT_CANCEL,
            desc: "Cancel an active HTTP authentication prompt for a tab.",
            sig: "auth_prompt_cancel(tab_id?, dry_run?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    );
    register_oauth_popups(b, state)
}

fn register_oauth_popups<A: EngineAdapter + 'static>(
    mut b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_OAUTH_POPUP_LIST,
            desc: "List tracked OAuth popup windows.",
            sig: "oauth_popup_list()",
            schema: empty_schema(),
            ann: read_only(),
        },
    );
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_OAUTH_POPUP_INSPECT,
            desc: "Inspect the URL and state of an OAuth popup window.",
            sig: "oauth_popup_inspect(popup_id)",
            schema: obj_schema(json!({ "popup_id": { "type": "string" } }), &["popup_id"]),
            ann: read_only(),
        },
    );
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_OAUTH_POPUP_FOCUS,
            desc: "Focus an OAuth popup window.",
            sig: "oauth_popup_focus(popup_id, dry_run?)",
            schema: obj_schema(
                json!({
                    "popup_id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["popup_id"],
            ),
            ann: mutating(),
        },
    );
    reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_OAUTH_POPUP_CANCEL,
            desc: "Cancel and remove a tracked OAuth popup window.",
            sig: "oauth_popup_cancel(popup_id, dry_run?)",
            schema: obj_schema(
                json!({
                    "popup_id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["popup_id"],
            ),
            ann: mutating(),
        },
    )
}

fn register_passkeys<A: EngineAdapter + 'static>(
    mut b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_PASSKEY_LIST,
            desc: "List stored passkey metadata entries.",
            sig: "passkey_list(rp_id?)",
            schema: obj_schema(json!({ "rp_id": { "type": "string" } }), &[]),
            ann: read_only(),
        },
    );
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_PASSKEY_CREATE,
            desc: "Create a new passkey metadata entry.",
            sig: "passkey_create(rp_id, user_name, id?, label?, dry_run?)",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "rp_id": { "type": "string" },
                    "user_name": { "type": "string" },
                    "label": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["rp_id", "user_name"],
            ),
            ann: mutating(),
        },
    );
    register_passkey_mutations(b, state)
}

fn register_passkey_mutations<A: EngineAdapter + 'static>(
    mut b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_PASSKEY_DELETE,
            desc: "Delete a stored passkey metadata entry by id.",
            sig: "passkey_delete(id, dry_run?)",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id"],
            ),
            ann: mutating(),
        },
    );
    reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_PASSKEY_RENAME,
            desc: "Rename the display label of a stored passkey entry.",
            sig: "passkey_rename(id, label, dry_run?)",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "label": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id", "label"],
            ),
            ann: mutating(),
        },
    )
}

fn register_certs_and_containers<A: EngineAdapter + 'static>(
    mut b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_CLIENT_CERT_LIST,
            desc: "List available client TLS certificates.",
            sig: "client_cert_list(origin?)",
            schema: obj_schema(json!({ "origin": { "type": "string" } }), &[]),
            ann: read_only(),
        },
    );
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_CLIENT_CERT_SELECT,
            desc: "Select a client TLS certificate for an origin.",
            sig: "client_cert_select(origin, cert_id, dry_run?)",
            schema: obj_schema(
                json!({
                    "origin": { "type": "string" },
                    "cert_id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["origin", "cert_id"],
            ),
            ann: mutating(),
        },
    );
    register_containers_and_reset(b, state)
}

fn register_containers_and_reset<A: EngineAdapter + 'static>(
    mut b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_CONTAINER_CREATE,
            desc: "Create a new auth isolation container.",
            sig: "container_create(name, id?, color?, dry_run?)",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "name": { "type": "string" },
                    "color": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["name"],
            ),
            ann: mutating(),
        },
    );
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_CONTAINER_LIST,
            desc: "List configured auth isolation containers.",
            sig: "container_list()",
            schema: empty_schema(),
            ann: read_only(),
        },
    );
    register_container_ops_and_reset(b, state)
}

fn register_container_ops_and_reset<A: EngineAdapter + 'static>(
    mut b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_CONTAINER_ASSIGN,
            desc: "Assign a tab to an auth isolation container.",
            sig: "container_assign(container_id, tab_id, dry_run?)",
            schema: obj_schema(
                json!({
                    "container_id": { "type": "string" },
                    "tab_id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["container_id", "tab_id"],
            ),
            ann: mutating(),
        },
    );
    b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_CONTAINER_DELETE,
            desc: "Delete an auth isolation container by id.",
            sig: "container_delete(id, dry_run?)",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id"],
            ),
            ann: mutating(),
        },
    );
    reg(
        b,
        state,
        CapSpec {
            name: BROWSER_AUTH_SITE_SESSION_RESET,
            desc: "Reset session cookies for a specific site origin.",
            sig: "site_session_reset(origin, domain?, dry_run?)",
            schema: obj_schema(
                json!({
                    "origin": { "type": "string" },
                    "domain": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["origin"],
            ),
            ann: mutating(),
        },
    )
}
