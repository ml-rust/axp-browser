//! Schema registration for Wave 4b `browser.privacy.*` capabilities (22 ops).

use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_PRIVACY_CLEAR_BROWSING_DATA, BROWSER_PRIVACY_CONTENT_BLOCKER_RULES_EDIT,
    BROWSER_PRIVACY_CONTENT_BLOCKER_RULES_LIST, BROWSER_PRIVACY_CONTENT_BLOCKER_STATUS,
    BROWSER_PRIVACY_CONTENT_BLOCKER_TOGGLE_SITE, BROWSER_PRIVACY_COOKIES_CLEAR,
    BROWSER_PRIVACY_COOKIES_DELETE, BROWSER_PRIVACY_COOKIES_LIST, BROWSER_PRIVACY_COOKIES_WRITE,
    BROWSER_PRIVACY_DOH_CONFIGURE, BROWSER_PRIVACY_DOH_READ, BROWSER_PRIVACY_PROXY_CONFIGURE,
    BROWSER_PRIVACY_PROXY_READ, BROWSER_PRIVACY_REFERRER_POLICY_READ,
    BROWSER_PRIVACY_REFERRER_POLICY_SET, BROWSER_PRIVACY_SITE_DATA_CLEAR,
    BROWSER_PRIVACY_SITE_DATA_INSPECT, BROWSER_PRIVACY_THIRD_PARTY_COOKIE_EXCEPTIONS_MANAGE,
    BROWSER_PRIVACY_TLS_EXCEPTION_LIST, BROWSER_PRIVACY_TLS_EXCEPTION_REMOVE,
    BROWSER_PRIVACY_TRACKING_PROTECTION_READ, BROWSER_PRIVACY_TRACKING_PROTECTION_SET,
};
use axp_core::{InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave4b::privacy;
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
                let res = privacy::dispatch_privacy(&st, name, &params)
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

/// Register all 22 `browser.privacy.*` capabilities on `builder`.
pub(super) fn register_privacy_schemas<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_cookies(builder, state);
    let builder = register_protection(builder, state);
    let builder = register_content_blocker(builder, state);
    register_network(builder, state)
}

fn register_cookies<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_COOKIES_LIST,
            desc: "List cookies visible to the current profile or domain.",
            sig: "browser.privacy.cookies_list({domain?})",
            schema: obj_schema(json!({ "domain": { "type": "string" } }), &[]),
            ann: read_only(),
        },
    );
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_COOKIES_WRITE,
            desc: "Create or overwrite a cookie entry in the store.",
            sig: "browser.privacy.cookies_write({domain, name, value?, path?, key?, secure?, http_only?, same_site?, expires_ms?, dry_run?})",
            schema: obj_schema(
                json!({
                    "domain": { "type": "string" },
                    "name": { "type": "string" },
                    "value": { "type": "string" },
                    "path": { "type": "string" },
                    "key": { "type": "string" },
                    "secure": { "type": "boolean" },
                    "http_only": { "type": "boolean" },
                    "same_site": { "type": "string" },
                    "expires_ms": { "type": "integer" },
                    "dry_run": { "type": "boolean" },
                }),
                &["domain", "name"],
            ),
            ann: mutating(),
        },
    );
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_COOKIES_DELETE,
            desc: "Delete a single cookie entry by storage key.",
            sig: "browser.privacy.cookies_delete({key, dry_run?})",
            schema: obj_schema(
                json!({ "key": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["key"],
            ),
            ann: mutating(),
        },
    );
    reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_COOKIES_CLEAR,
            desc: "Clear cookies globally or for a specified domain.",
            sig: "browser.privacy.cookies_clear({domain?, dry_run?})",
            schema: obj_schema(
                json!({ "domain": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &[],
            ),
            ann: mutating(),
        },
    )
}

fn register_protection<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_CLEAR_BROWSING_DATA,
            desc: "Clear browsing data categories such as cookies.",
            sig: "browser.privacy.clear_browsing_data({cookies?, categories?, dry_run?})",
            schema: obj_schema(
                json!({
                    "cookies": { "type": "boolean" },
                    "categories": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    );
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_TRACKING_PROTECTION_READ,
            desc: "Read the active tracking protection mode.",
            sig: "browser.privacy.tracking_protection_read({})",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    );
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_TRACKING_PROTECTION_SET,
            desc: "Set the active tracking protection mode.",
            sig: "browser.privacy.tracking_protection_set({mode, dry_run?})",
            schema: obj_schema(
                json!({ "mode": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["mode"],
            ),
            ann: mutating(),
        },
    );
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_SITE_DATA_INSPECT,
            desc: "Inspect stored site data for a domain or profile.",
            sig: "browser.privacy.site_data_inspect({domain?})",
            schema: obj_schema(json!({ "domain": { "type": "string" } }), &[]),
            ann: read_only(),
        },
    );
    reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_SITE_DATA_CLEAR,
            desc: "Clear stored site data for a domain or profile.",
            sig: "browser.privacy.site_data_clear({domain?, dry_run?})",
            schema: obj_schema(
                json!({ "domain": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &[],
            ),
            ann: mutating(),
        },
    )
}

fn register_content_blocker<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_CONTENT_BLOCKER_STATUS,
            desc: "Read content blocker status and disabled sites.",
            sig: "browser.privacy.content_blocker_status({})",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    );
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_CONTENT_BLOCKER_TOGGLE_SITE,
            desc: "Toggle the content blocker for a specific site.",
            sig: "browser.privacy.content_blocker_toggle_site({site, enabled?, dry_run?})",
            schema: obj_schema(
                json!({
                    "site": { "type": "string" },
                    "enabled": { "type": "boolean" },
                    "dry_run": { "type": "boolean" },
                }),
                &["site"],
            ),
            ann: mutating(),
        },
    );
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_CONTENT_BLOCKER_RULES_LIST,
            desc: "List configured content blocker rules.",
            sig: "browser.privacy.content_blocker_rules_list({})",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    );
    reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_CONTENT_BLOCKER_RULES_EDIT,
            desc: "Replace, add, or remove content blocker rules.",
            sig: "browser.privacy.content_blocker_rules_edit({rules?, add?, remove?, dry_run?})",
            schema: obj_schema(
                json!({
                    "rules": { "type": "array", "items": { "type": "string" } },
                    "add": { "type": "string" },
                    "remove": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    )
}

fn register_network<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_doh_proxy(builder, state);
    register_tls_referrer(builder, state)
}

fn register_doh_proxy<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_DOH_READ,
            desc: "Read DNS-over-HTTPS (DoH) configuration.",
            sig: "browser.privacy.doh_read({})",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    );
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_DOH_CONFIGURE,
            desc: "Configure DNS-over-HTTPS (DoH) settings.",
            sig: "browser.privacy.doh_configure({enabled?, provider?, dry_run?})",
            schema: obj_schema(
                json!({
                    "enabled": { "type": "boolean" },
                    "provider": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    );
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_PROXY_READ,
            desc: "Read the active proxy configuration.",
            sig: "browser.privacy.proxy_read({})",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    );
    reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_PROXY_CONFIGURE,
            desc: "Configure proxy mode, URL, and bypass list.",
            sig: "browser.privacy.proxy_configure({mode?, url?, bypass?, dry_run?})",
            schema: obj_schema(
                json!({
                    "mode": { "type": "string" },
                    "url": { "type": "string" },
                    "bypass": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    )
}

fn register_tls_referrer<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_TLS_EXCEPTION_LIST,
            desc: "List configured TLS certificate exceptions.",
            sig: "browser.privacy.tls_exception_list({})",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    );
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_TLS_EXCEPTION_REMOVE,
            desc: "Remove an existing TLS certificate exception.",
            sig: "browser.privacy.tls_exception_remove({host, dry_run?})",
            schema: obj_schema(
                json!({ "host": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["host"],
            ),
            ann: mutating(),
        },
    );
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_REFERRER_POLICY_READ,
            desc: "Read the active HTTP referrer policy.",
            sig: "browser.privacy.referrer_policy_read({})",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    );
    let builder = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_REFERRER_POLICY_SET,
            desc: "Set the active HTTP referrer policy.",
            sig: "browser.privacy.referrer_policy_set({policy, dry_run?})",
            schema: obj_schema(
                json!({ "policy": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["policy"],
            ),
            ann: mutating(),
        },
    );
    reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_PRIVACY_THIRD_PARTY_COOKIE_EXCEPTIONS_MANAGE,
            desc: "List, add, or remove third-party cookie exceptions.",
            sig: "browser.privacy.third_party_cookie_exceptions_manage({action?, origin?, dry_run?})",
            schema: obj_schema(
                json!({
                    "action": { "type": "string" },
                    "origin": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    )
}
