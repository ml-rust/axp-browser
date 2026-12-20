//! End-to-end integration tests for the dual extension broker.

use axp_browser_ext::{
    ContentScriptAction, DnrAction, DnrActionType, DnrCondition, DnrRule, ExtError, ExtHostCommand,
    ExtHostEvent, ExtensionBroker, MAX_EXT_STORAGE_BYTES, WasmLimits, matches_url_pattern,
    parse_mv3_manifest,
};
use axp_browser_net::{FilterDecision, FilterRequest, FilterResourceType};
use axp_browser_proto::{ExtensionId, ExtensionKind, ShieldMode};
use url::Url;

// (module (func (export "add_one") (param i32) (result i32) local.get 0 i32.const 1 i32.add))
const ADD_ONE_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f,
    0x03, 0x02, 0x01, 0x00, 0x07, 0x0b, 0x01, 0x07, b'a', b'd', b'd', b'_', b'o', b'n', b'e', 0x00,
    0x00, 0x0a, 0x09, 0x01, 0x07, 0x00, 0x20, 0x00, 0x41, 0x01, 0x6a, 0x0b,
];

// (module (func (export "spin") (param i32) (result i32) (loop (br 0)) (i32.const 0)))
const SPIN_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f,
    0x03, 0x02, 0x01, 0x00, 0x07, 0x08, 0x01, 0x04, b's', b'p', b'i', b'n', 0x00, 0x00, 0x0a, 0x0b,
    0x01, 0x09, 0x00, 0x03, 0x40, 0x0c, 0x00, 0x0b, 0x41, 0x00, 0x0b,
];

#[test]
fn broker_executes_wasm_and_enforces_fuel_limit() {
    let mut broker = ExtensionBroker::new().expect("broker initializes");
    let adder_id = ExtensionId::new("adder").expect("valid id");
    let spinner_id = ExtensionId::new("spinner").expect("valid id");

    broker
        .install_wasm(adder_id.clone(), ADD_ONE_WASM, &["compute"])
        .expect("install add_one");
    broker
        .install_wasm(spinner_id.clone(), SPIN_WASM, &[])
        .expect("install spin");

    assert_eq!(
        broker.extension_kind(&adder_id),
        Some(ExtensionKind::WasmComponent)
    );
    let out = broker
        .execute_wasm_i32(&adder_id, "add_one", 41, &WasmLimits::default())
        .expect("add_one executes");
    assert_eq!(out, 42);

    let trap = broker.execute_wasm_i32(
        &spinner_id,
        "spin",
        0,
        &WasmLimits {
            fuel_budget: 500,
            ..WasmLimits::default()
        },
    );
    assert_eq!(trap, Err(ExtError::FuelExhausted));
}

#[test]
fn broker_installs_mv3_dnr_and_blocks_tracker() {
    let mut broker = ExtensionBroker::new().expect("broker initializes");
    let id = ExtensionId::new("privacy-shield").expect("valid id");
    let manifest = r#"{
        "manifest_version": 3,
        "name": "Privacy Shield",
        "version": "1.0.0",
        "permissions": ["declarativeNetRequest", "storage"]
    }"#;
    let rules = vec![DnrRule {
        id: 10,
        action: DnrAction {
            action_type: DnrActionType::Block,
        },
        condition: DnrCondition {
            url_filter: "||ads.tracker.example/".to_owned(),
            domains: Vec::new(),
            resource_types: vec!["script".to_owned()],
        },
    }];

    broker
        .install_mv3(id.clone(), manifest, &rules, &["rules.reload"])
        .expect("install mv3");
    assert_eq!(broker.extension_kind(&id), Some(ExtensionKind::Mv3Package));

    let tracker_url = Url::parse("https://ads.tracker.example/track.js").expect("valid url");
    let req = FilterRequest {
        url: &tracker_url,
        top_site: Some("https://news.example"),
        initiator_origin: Some("https://news.example"),
        resource_type: FilterResourceType::Script,
        is_third_party: true,
    };
    assert_eq!(
        broker.check_network_request(&req, ShieldMode::Standard),
        FilterDecision::Block {
            rule: "dnr:10".to_owned()
        }
    );

    broker.uninstall(&id).expect("uninstall succeeds");
    assert_eq!(
        broker.check_network_request(&req, ShieldMode::Standard),
        FilterDecision::Allow
    );
}

#[test]
fn broker_denies_ungranted_capability_and_enforces_storage_quota() {
    let mut broker = ExtensionBroker::new().expect("broker initializes");
    let id = ExtensionId::new("notes-ext").expect("valid id");
    broker
        .install_wasm(id.clone(), ADD_ONE_WASM, &["notes.read"])
        .expect("install wasm");

    assert_eq!(
        broker.check_capability(&id, "notes.read"),
        Ok("ext.notes-ext.notes.read".to_owned())
    );
    assert_eq!(
        broker.check_capability(&id, "notes.delete"),
        Err(ExtError::CapabilityDenied(
            "ext.notes-ext.notes.delete".to_owned()
        ))
    );

    broker
        .write_storage(&id, "k".to_owned(), "value".to_owned())
        .expect("small write fits");
    assert_eq!(
        broker.read_storage(&id, "k").expect("read ok"),
        Some("value")
    );

    let oversized = "x".repeat(MAX_EXT_STORAGE_BYTES);
    let err = broker.write_storage(&id, "big".to_owned(), oversized);
    assert!(matches!(err, Err(ExtError::StorageQuotaExceeded(_))));

    assert_eq!(
        broker.remove_storage(&id, "k").expect("remove ok"),
        Some("value".to_owned())
    );
    assert_eq!(broker.read_storage(&id, "k").expect("read ok"), None);
}

// (module (func (export "on_tab_navigated") (param i32) (result i32) local.get 0 i32.const 10 i32.add))
const ON_TAB_NAVIGATED_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f,
    0x03, 0x02, 0x01, 0x00, 0x07, 0x14, 0x01, 0x10, b'o', b'n', b'_', b't', b'a', b'b', b'_', b'n',
    b'a', b'v', b'i', b'g', b'a', b't', b'e', b'd', 0x00, 0x00, 0x0a, 0x09, 0x01, 0x07, 0x00, 0x20,
    0x00, 0x41, 0x0a, 0x6a, 0x0b,
];

#[test]
fn mv3_manifest_parses_background_and_content_scripts() -> Result<(), Box<dyn std::error::Error>> {
    let manifest_json = r#"{
        "manifest_version": 3,
        "name": "Reader Enhancer",
        "version": "2.0.0",
        "background": {
            "service_worker": "sw.js",
            "wasm_module": "worker.wasm"
        },
        "content_scripts": [
            {
                "matches": ["https://*.example.com/articles/*"],
                "js": ["content.js"],
                "css": ["reader.css"],
                "run_at": "document_end"
            }
        ]
    }"#;
    let parsed = parse_mv3_manifest(manifest_json)?;
    let bg = parsed
        .background
        .ok_or("expected background config in manifest")?;
    assert_eq!(bg.service_worker.as_deref(), Some("sw.js"));
    assert_eq!(bg.wasm_module.as_deref(), Some("worker.wasm"));
    assert_eq!(parsed.content_scripts.len(), 1);
    assert_eq!(
        parsed.content_scripts[0].run_at.as_deref(),
        Some("document_end")
    );

    assert!(matches_url_pattern("<all_urls>", "https://docs.rs/"));
    assert!(matches_url_pattern(
        "https://*.example.com/articles/*",
        "https://news.example.com/articles/42"
    ));
    assert!(matches_url_pattern(
        "https://*.example.com/articles/*",
        "https://example.com/articles/home"
    ));
    assert!(!matches_url_pattern(
        "https://*.example.com/articles/*",
        "http://news.example.com/articles/42"
    ));
    assert!(!matches_url_pattern(
        "https://*.example.com/articles/*",
        "https://other.org/articles/42"
    ));
    Ok(())
}

#[test]
fn broker_handles_typed_host_commands_and_enforces_storage_quota()
-> Result<(), Box<dyn std::error::Error>> {
    let mut broker = ExtensionBroker::new()?;
    let id = ExtensionId::new("cmd-ext")?;
    let manifest = r#"{
        "manifest_version": 3,
        "name": "Command Extension",
        "version": "1.0.0"
    }"#;
    broker.install_mv3(
        id.clone(),
        manifest,
        &[],
        &[
            "tabs.read",
            "storage.read",
            "storage.write",
            "rules.reload",
            "cap.emit",
        ],
    )?;

    let tab_res = broker.handle_command(&id, ExtHostCommand::QueryActiveTab)?;
    assert_eq!(tab_res["status"], "ok");

    let write_res = broker.handle_command(
        &id,
        ExtHostCommand::WriteStorage {
            key: "theme".to_owned(),
            value: "dark".to_owned(),
        },
    )?;
    assert_eq!(write_res["written"], true);

    let read_res = broker.handle_command(
        &id,
        ExtHostCommand::ReadStorage {
            key: "theme".to_owned(),
        },
    )?;
    assert_eq!(read_res["value"], "dark");

    let quota_err = broker.handle_command(
        &id,
        ExtHostCommand::WriteStorage {
            key: "huge".to_owned(),
            value: "z".repeat(MAX_EXT_STORAGE_BYTES),
        },
    );
    assert!(matches!(quota_err, Err(ExtError::StorageQuotaExceeded(_))));

    let remove_res = broker.handle_command(
        &id,
        ExtHostCommand::RemoveStorage {
            key: "theme".to_owned(),
        },
    )?;
    assert_eq!(remove_res["removed"], true);

    let rules_json = serde_json::json!([
        {
            "id": 99,
            "action": { "type": "block" },
            "condition": { "urlFilter": "||bad.example/", "resourceTypes": ["script"] }
        }
    ])
    .to_string();
    let dnr_res = broker.handle_command(
        &id,
        ExtHostCommand::RegisterDnrRules {
            ruleset_id: "main".to_owned(),
            rules_json,
        },
    )?;
    assert_eq!(dnr_res["rule_count"], 1);

    let emit_res = broker.handle_command(
        &id,
        ExtHostCommand::EmitCapabilityResult {
            capability: "ext.cmd-ext.cap.emit".to_owned(),
            payload: serde_json::json!({ "ok": true }),
        },
    )?;
    assert_eq!(emit_res["payload"]["ok"], true);

    let denied = broker.handle_command(
        &id,
        ExtHostCommand::EmitCapabilityResult {
            capability: "ext.cmd-ext.ungranted".to_owned(),
            payload: serde_json::json!({}),
        },
    );
    assert!(matches!(denied, Err(ExtError::CapabilityDenied(_))));

    let css_denied = broker.handle_command(
        &id,
        ExtHostCommand::InjectCss {
            tab_id: 1,
            css: "body { color: red; }".to_owned(),
        },
    );
    assert!(matches!(css_denied, Err(ExtError::CapabilityDenied(_))));

    let summaries = broker.list_extensions();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].id, id);
    assert!(summaries[0].has_dnr_filter);
    Ok(())
}

#[test]
fn broker_dispatches_content_scripts_and_wasm_event_hooks() -> Result<(), Box<dyn std::error::Error>>
{
    let mut broker = ExtensionBroker::new()?;
    let mv3_id = ExtensionId::new("cs-ext")?;
    let wasm_id = ExtensionId::new("hook-ext")?;

    let manifest = r#"{
        "manifest_version": 3,
        "name": "Content Script Ext",
        "version": "1.0.0",
        "content_scripts": [
            {
                "matches": ["https://docs.example/*"],
                "js": ["inject.js"],
                "css": ["style.css"],
                "run_at": "document_idle"
            }
        ]
    }"#;
    broker.install_mv3(mv3_id.clone(), manifest, &[], &[])?;
    broker.install_wasm(wasm_id.clone(), ON_TAB_NAVIGATED_WASM, &[])?;

    let matched = broker.dispatch_content_scripts(7, "https://docs.example/guide/intro");
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].0, mv3_id);
    assert!(matched[0].1.iter().any(|action| matches!(
        action,
        ContentScriptAction::InjectCss { css } if css == "style.css"
    )));
    assert!(matched[0].1.iter().any(|action| matches!(
        action,
        ContentScriptAction::DispatchWasmHook { export_name, .. } if export_name == "on_content_script"
    )));
    assert!(matched[0].1.iter().any(|action| matches!(
        action,
        ContentScriptAction::NotifyEvent {
            event: ExtHostEvent::TabNavigated { tab_id: 7, .. }
        }
    )));

    let unmatched = broker.dispatch_content_scripts(8, "https://other.example/");
    assert!(unmatched.is_empty());

    let event = ExtHostEvent::TabNavigated {
        tab_id: 7,
        url: "https://docs.example/guide/intro".to_owned(),
    };
    let hook_results = broker.dispatch_event(&event, &WasmLimits::default());
    assert_eq!(hook_results.len(), 1);
    assert_eq!(hook_results[0].0, wasm_id);
    // event_code for TabNavigated is 1; ON_TAB_NAVIGATED_WASM returns event_code + 10 = 11.
    assert_eq!(hook_results[0].1, Ok(11));

    let summaries = broker.list_extensions();
    assert_eq!(summaries.len(), 2);
    Ok(())
}

#[test]
fn loads_unpacked_mv3_runs_service_worker_and_rejects_traversal()
-> Result<(), Box<dyn std::error::Error>> {
    use axp_browser_ext::ServiceWorkerLimits;
    use std::fs;

    let temp_root =
        std::env::temp_dir().join(format!("axp-ext-unpacked-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_root);
    fs::create_dir_all(temp_root.join("rules"))?;

    let manifest = r#"{
        "manifest_version": 3,
        "name": "Demo Unpacked",
        "version": "1.2.3",
        "permissions": ["storage", "declarativeNetRequest", "tabs"],
        "background": { "service_worker": "sw.js" },
        "content_scripts": [
            { "matches": ["https://*.example/*"], "js": ["content.js"], "css": ["style.css"] }
        ],
        "declarative_net_request": {
            "rule_resources": [
                { "id": "default", "enabled": true, "path": "rules/dnr.json" }
            ]
        }
    }"#;
    let sw_js = r#"
        chrome.storage.local.set({ count: 1, mode: "active" });
        chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
            if (msg.type === "ping") {
                const current = chrome.storage.local.get("count");
                const next = (current.count || 0) + 1;
                chrome.storage.local.set({ count: next });
                sendResponse({ pong: true, extId: chrome.runtime.id, count: next, echo: msg.value });
            }
        });
    "#;
    let dnr_json = r#"[
        {
            "id": 42,
            "action": { "type": "block" },
            "condition": { "urlFilter": "||tracker.unpacked.example/", "resourceTypes": ["script"] }
        }
    ]"#;
    fs::write(temp_root.join("manifest.json"), manifest)?;
    fs::write(temp_root.join("sw.js"), sw_js)?;
    fs::write(temp_root.join("content.js"), "document.title = 'injected';")?;
    fs::write(temp_root.join("style.css"), "body { color: teal; }")?;
    fs::write(temp_root.join("rules/dnr.json"), dnr_json)?;

    let mut broker = ExtensionBroker::new()?;
    let id = ExtensionId::new("demo-unpacked")?;
    let loaded = broker.install_unpacked_mv3(
        id.clone(),
        &temp_root,
        &["storage.read", "storage.write", "tabs.read", "rules.reload"],
        ServiceWorkerLimits::default(),
    )?;
    assert_eq!(loaded.manifest.name, "Demo Unpacked");
    assert_eq!(loaded.dnr_rules.len(), 1);
    assert!(loaded.content_scripts_js.contains_key("content.js"));
    assert!(loaded.content_scripts_css.contains_key("style.css"));

    assert_eq!(broker.read_storage(&id, "count")?, Some("1"));
    assert_eq!(broker.read_storage(&id, "mode")?, Some("active"));

    let reply = broker.dispatch_extension_message(
        &id,
        serde_json::json!({ "type": "ping", "value": "hello" }),
        serde_json::json!({ "tabId": 3 }),
    )?;
    assert_eq!(
        reply,
        Some(serde_json::json!({
            "pong": true,
            "extId": "demo-unpacked",
            "count": 2,
            "echo": "hello"
        }))
    );
    assert_eq!(broker.read_storage(&id, "count")?, Some("2"));

    let blocked_url = Url::parse("https://tracker.unpacked.example/a.js")?;
    let req = FilterRequest {
        url: &blocked_url,
        top_site: Some("https://site.example"),
        initiator_origin: Some("https://site.example"),
        resource_type: FilterResourceType::Script,
        is_third_party: true,
    };
    assert_eq!(
        broker.check_network_request(&req, ShieldMode::Standard),
        FilterDecision::Block {
            rule: "dnr:42".to_owned()
        }
    );

    let _ = fs::remove_dir_all(&temp_root);
    Ok(())
}

#[test]
fn unpacked_loader_rejects_path_traversal_manifest() -> Result<(), Box<dyn std::error::Error>> {
    use axp_browser_ext::load_unpacked_extension;
    use std::fs;

    let bad_dir =
        std::env::temp_dir().join(format!("axp-ext-traversal-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&bad_dir);
    fs::create_dir_all(&bad_dir)?;
    fs::write(
        bad_dir.join("manifest.json"),
        r#"{
            "manifest_version": 3,
            "name": "Evil",
            "version": "1.0.0",
            "background": { "service_worker": "../escape.js" }
        }"#,
    )?;
    let err = load_unpacked_extension(&bad_dir);
    assert!(matches!(err, Err(ExtError::PathTraversal(_))));
    let _ = fs::remove_dir_all(&bad_dir);
    Ok(())
}
