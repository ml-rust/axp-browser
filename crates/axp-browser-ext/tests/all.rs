//! End-to-end integration tests for the dual extension broker.

use axp_browser_ext::{
    DnrAction, DnrActionType, DnrCondition, DnrRule, ExtError, ExtensionBroker,
    MAX_EXT_STORAGE_BYTES, WasmLimits,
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
