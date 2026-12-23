//! Schema registration for Wave 5a `browser.credentials.*` (15) and
//! `browser.prompts.*` (14) capabilities (29 ops total).

use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_CREDENTIALS_ADDRESS_ADD, BROWSER_CREDENTIALS_ADDRESS_AUTOFILL,
    BROWSER_CREDENTIALS_ADDRESS_DELETE, BROWSER_CREDENTIALS_ADDRESS_EDIT,
    BROWSER_CREDENTIALS_ADDRESS_LIST, BROWSER_CREDENTIALS_AUTOFILL,
    BROWSER_CREDENTIALS_FIND_ACCOUNT, BROWSER_CREDENTIALS_NEVER_SAVE_ADD,
    BROWSER_CREDENTIALS_NEVER_SAVE_LIST, BROWSER_CREDENTIALS_NEVER_SAVE_REMOVE,
    BROWSER_CREDENTIALS_PASSWORD_BREACH_CHECK, BROWSER_CREDENTIALS_PASSWORD_GENERATE,
    BROWSER_CREDENTIALS_PAYMENT_LIST, BROWSER_CREDENTIALS_SAVE, BROWSER_CREDENTIALS_UPDATE,
    BROWSER_PROMPTS_INFOBAR_ACCEPT, BROWSER_PROMPTS_INFOBAR_DISMISS,
    BROWSER_PROMPTS_INFOBAR_INSPECT, BROWSER_PROMPTS_INFOBAR_LIST,
    BROWSER_PROMPTS_NOTIFICATION_CLICK, BROWSER_PROMPTS_NOTIFICATION_DISMISS,
    BROWSER_PROMPTS_NOTIFICATION_LIST, BROWSER_PROMPTS_NOTIFICATION_MUTE_ORIGIN,
    BROWSER_PROMPTS_PERMISSION_PROMPT_ALLOW, BROWSER_PROMPTS_PERMISSION_PROMPT_ALLOW_ONCE,
    BROWSER_PROMPTS_PERMISSION_PROMPT_DENY, BROWSER_PROMPTS_PERMISSION_PROMPT_DISMISS,
    BROWSER_PROMPTS_PERMISSION_PROMPT_INSPECT, BROWSER_PROMPTS_PERMISSION_PROMPT_LIST,
};
use axp_core::{InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave5a::{credentials, prompts};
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

fn reg_cred<A: EngineAdapter + 'static>(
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
                let res = credentials::dispatch_credentials(&st, name, &params)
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

fn reg_prompt<A: EngineAdapter + 'static>(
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
                let res = prompts::dispatch_prompts(&st, name, &params)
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

/// Register all 29 `browser.credentials.*` (15) and `browser.prompts.*` (14) capabilities.
pub(super) fn register_wave5a_schemas_a<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_cred_accounts(builder, state);
    let builder = register_cred_addresses(builder, state);
    let builder = register_cred_misc(builder, state);
    let builder = register_perm_prompts(builder, state);
    register_notifs_infobars(builder, state)
}

fn register_cred_accounts<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg_cred(
        builder,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_FIND_ACCOUNT,
            desc: "Find saved credential account metadata matching an origin or query.",
            sig: "find_account(origin?, query?) -> { accounts, count }",
            schema: obj_schema(
                json!({ "origin": { "type": "string" }, "query": { "type": "string" } }),
                &[],
            ),
            ann: read_only(),
        },
    );
    let b = reg_cred(
        b,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_AUTOFILL,
            desc: "Autofill a saved credential without exposing raw secrets.",
            sig: "autofill(id, dry_run?) -> { filled, id, origin, username }",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
    );
    let b = reg_cred(
        b,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_SAVE,
            desc: "Save credential metadata for an origin and username.",
            sig: "save(origin, username, id?, label?, dry_run?) -> { saved, account }",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "origin": { "type": "string" },
                    "username": { "type": "string" },
                    "label": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["origin", "username"],
            ),
            ann: mutating(),
        },
    );
    reg_cred(
        b,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_UPDATE,
            desc: "Update existing credential metadata for an account.",
            sig: "update(id, username?, label?, dry_run?) -> { updated, account }",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "username": { "type": "string" },
                    "label": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id"],
            ),
            ann: mutating(),
        },
    )
}

fn register_cred_addresses<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let addr_props = json!({
        "id": { "type": "string" },
        "full_name": { "type": "string" },
        "street": { "type": "string" },
        "city": { "type": "string" },
        "postal_code": { "type": "string" },
        "country": { "type": "string" },
        "email": { "type": "string" },
        "phone": { "type": "string" },
        "dry_run": { "type": "boolean" },
    });
    let b = reg_cred(
        builder,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_ADDRESS_LIST,
            desc: "List saved autofill addresses.",
            sig: "address_list() -> { addresses, count }",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    );
    let b = reg_cred(
        b,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_ADDRESS_ADD,
            desc: "Add a new autofill address.",
            sig: "address_add(full_name, street?, city?, ...) -> { added, address }",
            schema: obj_schema(addr_props.clone(), &["full_name"]),
            ann: mutating(),
        },
    );
    let b = reg_cred(
        b,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_ADDRESS_EDIT,
            desc: "Edit an existing autofill address.",
            sig: "address_edit(id, full_name?, street?, ...) -> { updated, address }",
            schema: obj_schema(addr_props, &["id"]),
            ann: mutating(),
        },
    );
    let b = reg_cred(
        b,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_ADDRESS_DELETE,
            desc: "Delete a saved autofill address.",
            sig: "address_delete(id, dry_run?) -> { deleted, found, id }",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
    );
    reg_cred(
        b,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_ADDRESS_AUTOFILL,
            desc: "Autofill a saved address into the active form.",
            sig: "address_autofill(id, dry_run?) -> { filled, address }",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
    )
}

fn register_cred_misc<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg_cred(
        builder,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_PAYMENT_LIST,
            desc: "List saved payment method metadata without raw card numbers.",
            sig: "payment_list() -> { payment_methods, count, masked }",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    );
    let b = reg_cred(
        b,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_PASSWORD_GENERATE,
            desc: "Generate a strong random password suggestion using CSPRNG.",
            sig: "password_generate(length?, symbols?) -> { password, length }",
            schema: obj_schema(
                json!({
                    "length": { "type": "integer" },
                    "symbols": { "type": "boolean" },
                }),
                &[],
            ),
            ann: CapabilityAnnotations::new()
                .with_read_only(true)
                .with_idempotent(false),
        },
    );
    let b = reg_cred(
        b,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_PASSWORD_BREACH_CHECK,
            desc: "Check saved credential metadata against breach status.",
            sig: "password_breach_check(origin?, id?) -> { checked_count, breached }",
            schema: obj_schema(
                json!({ "origin": { "type": "string" }, "id": { "type": "string" } }),
                &[],
            ),
            ann: read_only(),
        },
    );
    let b = reg_cred(
        b,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_NEVER_SAVE_LIST,
            desc: "List origins marked as never-save for credentials.",
            sig: "never_save_list() -> { origins, count }",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    );
    let b = reg_cred(
        b,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_NEVER_SAVE_ADD,
            desc: "Add an origin to the never-save credential list.",
            sig: "never_save_add(origin, dry_run?) -> { added, origin, count }",
            schema: obj_schema(
                json!({ "origin": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["origin"],
            ),
            ann: mutating(),
        },
    );
    reg_cred(
        b,
        state,
        CapSpec {
            name: BROWSER_CREDENTIALS_NEVER_SAVE_REMOVE,
            desc: "Remove an origin from the never-save credential list.",
            sig: "never_save_remove(origin, dry_run?) -> { removed, origin, count }",
            schema: obj_schema(
                json!({ "origin": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["origin"],
            ),
            ann: mutating(),
        },
    )
}

fn register_perm_prompts<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg_prompt(
        builder,
        state,
        CapSpec {
            name: BROWSER_PROMPTS_PERMISSION_PROMPT_LIST,
            desc: "List pending permission prompts.",
            sig: "permission_prompt_list() -> { items, kind, count }",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    );
    let b = reg_prompt(
        b,
        state,
        CapSpec {
            name: BROWSER_PROMPTS_PERMISSION_PROMPT_INSPECT,
            desc: "Inspect details of a pending permission prompt.",
            sig: "permission_prompt_inspect(id) -> { item }",
            schema: obj_schema(json!({ "id": { "type": "string" } }), &["id"]),
            ann: read_only(),
        },
    );
    let decide_schema = obj_schema(
        json!({
            "id": { "type": "string" },
            "permission": { "type": "string" },
            "dry_run": { "type": "boolean" },
        }),
        &["id"],
    );
    let b = reg_prompt(
        b,
        state,
        CapSpec {
            name: BROWSER_PROMPTS_PERMISSION_PROMPT_ALLOW,
            desc: "Allow a pending permission prompt persistently.",
            sig: "permission_prompt_allow(id, permission?, dry_run?) -> { applied, permission }",
            schema: decide_schema.clone(),
            ann: mutating(),
        },
    );
    let b = reg_prompt(
        b,
        state,
        CapSpec {
            name: BROWSER_PROMPTS_PERMISSION_PROMPT_ALLOW_ONCE,
            desc: "Allow a pending permission prompt once.",
            sig: "permission_prompt_allow_once(id, permission?, dry_run?) -> { applied, permission }",
            schema: decide_schema.clone(),
            ann: mutating(),
        },
    );
    let b = reg_prompt(
        b,
        state,
        CapSpec {
            name: BROWSER_PROMPTS_PERMISSION_PROMPT_DENY,
            desc: "Deny a pending permission prompt.",
            sig: "permission_prompt_deny(id, permission?, dry_run?) -> { applied, permission }",
            schema: decide_schema,
            ann: mutating(),
        },
    );
    reg_prompt(
        b,
        state,
        CapSpec {
            name: BROWSER_PROMPTS_PERMISSION_PROMPT_DISMISS,
            desc: "Dismiss a pending permission prompt without deciding.",
            sig: "permission_prompt_dismiss(id, dry_run?) -> { updated, item }",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
    )
}

fn register_notifs_infobars<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let id_mut_schema = obj_schema(
        json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
        &["id"],
    );
    let b = reg_prompt(
        builder,
        state,
        CapSpec {
            name: BROWSER_PROMPTS_NOTIFICATION_LIST,
            desc: "List active browser notifications.",
            sig: "notification_list() -> { items, kind, count }",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    );
    let b = reg_prompt(
        b,
        state,
        CapSpec {
            name: BROWSER_PROMPTS_NOTIFICATION_CLICK,
            desc: "Click an active browser notification.",
            sig: "notification_click(id, dry_run?) -> { updated, item }",
            schema: id_mut_schema.clone(),
            ann: mutating(),
        },
    );
    let b = reg_prompt(
        b,
        state,
        CapSpec {
            name: BROWSER_PROMPTS_NOTIFICATION_DISMISS,
            desc: "Dismiss an active browser notification.",
            sig: "notification_dismiss(id, dry_run?) -> { updated, item }",
            schema: id_mut_schema.clone(),
            ann: mutating(),
        },
    );
    let b = reg_prompt(
        b,
        state,
        CapSpec {
            name: BROWSER_PROMPTS_NOTIFICATION_MUTE_ORIGIN,
            desc: "Mute notifications from a specific origin.",
            sig: "notification_mute_origin(origin, dry_run?) -> { muted, origin, count }",
            schema: obj_schema(
                json!({ "origin": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["origin"],
            ),
            ann: mutating(),
        },
    );
    let b = reg_prompt(
        b,
        state,
        CapSpec {
            name: BROWSER_PROMPTS_INFOBAR_LIST,
            desc: "List active browser infobars.",
            sig: "infobar_list() -> { items, kind, count }",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    );
    let b = reg_prompt(
        b,
        state,
        CapSpec {
            name: BROWSER_PROMPTS_INFOBAR_INSPECT,
            desc: "Inspect details of an active browser infobar.",
            sig: "infobar_inspect(id) -> { item }",
            schema: obj_schema(json!({ "id": { "type": "string" } }), &["id"]),
            ann: read_only(),
        },
    );
    let b = reg_prompt(
        b,
        state,
        CapSpec {
            name: BROWSER_PROMPTS_INFOBAR_ACCEPT,
            desc: "Accept the primary action of an active browser infobar.",
            sig: "infobar_accept(id, dry_run?) -> { updated, item }",
            schema: id_mut_schema.clone(),
            ann: mutating(),
        },
    );
    reg_prompt(
        b,
        state,
        CapSpec {
            name: BROWSER_PROMPTS_INFOBAR_DISMISS,
            desc: "Dismiss an active browser infobar.",
            sig: "infobar_dismiss(id, dry_run?) -> { updated, item }",
            schema: id_mut_schema,
            ann: mutating(),
        },
    )
}
