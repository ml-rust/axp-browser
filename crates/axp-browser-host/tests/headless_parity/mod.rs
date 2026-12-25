//! Headless integration parity tests for the 5 operations whose ledger entries
//! require real positive + negative domain-state verification:
//! - `browser.query`
//! - `browser.batch`
//! - `browser.transfer`
//! - `browser.cookies`
//! - `browser.undo`

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axp_browser_host::{
    BrowserServerOptions, BrowserServerState, InProcessTestAdapter, dispatch_browser_capability,
};
use axp_browser_ipc::WireNodeEntry;
use axp_browser_net::base64_encode;
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn unique_temp_dir(label: &str) -> PathBuf {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("axp_hp_{label}_{}_{seq}", std::process::id()))
}

fn make_state() -> TestResult<Arc<BrowserServerState<InProcessTestAdapter>>> {
    Ok(Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions::insecure_for_tests(),
    )?))
}

fn make_restricted_state() -> TestResult<Arc<BrowserServerState<InProcessTestAdapter>>> {
    Ok(Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions::default(),
    )?))
}

fn make_node(slot_index: u32, role: &str, label: &str, value: Option<&str>) -> WireNodeEntry {
    WireNodeEntry {
        slot_index,
        slot_generation: 1,
        parent_slot: 0,
        role: role.to_owned(),
        label: label.to_owned(),
        value: value.map(str::to_owned),
        bounds: [0.0, f32::from(slot_index as u16) * 40.0, 120.0, 32.0],
        enabled: None,
        focused: None,
        selected: None,
        expanded: None,
    }
}

async fn open_and_observe(
    state: &Arc<BrowserServerState<InProcessTestAdapter>>,
    url: &str,
) -> TestResult<(u64, u64, u64, String)> {
    let opened = dispatch_browser_capability(state, "browser.open", &json!({ "url": url })).await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("open missing tab_id")?;
    let frame_id = opened["frame_id"].as_u64().ok_or("open missing frame_id")?;
    let control_gen = opened["control_generation"]
        .as_u64()
        .ok_or("open missing control_generation")?;
    state.adapter().script_mutation(
        frame_id,
        vec![make_node(1, "button", "Submit", Some("1"))],
        &[],
    )?;
    let queried = dispatch_browser_capability(
        state,
        "browser.query",
        &json!({ "tab": tab_id, "role": "button", "limit": 1 }),
    )
    .await?;
    let opaque_ref = queried["rows"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|n| n["ref"].as_str())
        .ok_or("query missing node ref")?
        .to_owned();
    Ok((tab_id, frame_id, control_gen, opaque_ref))
}

#[tokio::test]
async fn headless_query_positive_and_negative() -> TestResult {
    let state = make_state()?;
    let opened = dispatch_browser_capability(
        &state,
        "browser.open",
        &json!({ "url": "https://example.test/query-parity" }),
    )
    .await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("open missing tab_id")?;
    let frame_id = opened["frame_id"].as_u64().ok_or("open missing frame_id")?;

    state.adapter().script_mutation(
        frame_id,
        vec![
            make_node(1, "button", "Approve Order", Some("10")),
            make_node(2, "button", "Approve Quote", Some("25")),
            make_node(3, "textbox", "Note", Some("hello")),
        ],
        &[],
    )?;

    // Positive: filtered query returns only matching projected row with signed ref.
    let queried = dispatch_browser_capability(
        &state,
        "browser.query",
        &json!({
            "tab": tab_id,
            "role": "button",
            "name_contains": "approve",
            "predicates": [{ "field": "value", "op": "gte", "value": "20" }],
            "select": ["role", "name", "value"],
            "limit": 5,
        }),
    )
    .await?;
    assert_eq!(queried["content_trust"], "untrusted_web");
    assert_eq!(queried["truncated"], false);
    let rows = queried["rows"].as_array().ok_or("query missing rows")?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], "Approve Quote");
    assert_eq!(rows[0]["value"], "25");
    assert_eq!(rows[0]["role"], "button");
    let ref_token = rows[0]["ref"].as_str().ok_or("query row missing ref")?;
    assert!(!ref_token.is_empty());

    // Positive: result capping marks truncated=true when matches exceed limit.
    let capped = dispatch_browser_capability(
        &state,
        "browser.query",
        &json!({
            "tab": tab_id,
            "role": "button",
            "limit": 1,
        }),
    )
    .await?;
    assert_eq!(capped["rows"].as_array().map(Vec::len), Some(1));
    assert_eq!(capped["truncated"], true);

    // Negative: unknown tab id.
    let unknown_tab =
        dispatch_browser_capability(&state, "browser.query", &json!({ "tab": 999_999 })).await;
    assert!(unknown_tab.is_err(), "expected unknown tab id to fail");

    // Negative: invalid query operator.
    let bad_op = dispatch_browser_capability(
        &state,
        "browser.query",
        &json!({
            "tab": tab_id,
            "predicates": [{ "field": "value", "op": "regex", "value": ".*" }],
        }),
    )
    .await;
    assert!(bad_op.is_err(), "expected invalid query op to fail");

    // Negative: select field count exceeds maximum (32).
    let too_many_fields: Vec<String> = (0..33).map(|i| format!("field_{i}")).collect();
    let bad_select = dispatch_browser_capability(
        &state,
        "browser.query",
        &json!({
            "tab": tab_id,
            "select": too_many_fields,
        }),
    )
    .await;
    assert!(bad_select.is_err(), "expected oversized select list to fail");

    // Negative: missing grant fails closed under default options.
    let restricted = make_restricted_state()?;
    let denied = dispatch_browser_capability(
        &restricted,
        "browser.query",
        &json!({ "tab": tab_id }),
    )
    .await;
    assert!(denied.is_err(), "expected ungranted query to fail");

    Ok(())
}

#[tokio::test]
async fn headless_batch_positive_and_negative() -> TestResult {
    let state = make_state()?;
    let (tab_id, _frame_id, control_gen, opaque_ref) =
        open_and_observe(&state, "https://example.test/batch-parity").await?;

    let seq_before = state.get_tab(tab_id).await?.mutation_seq;

    // Positive: dry_run validates steps without advancing mutation_seq.
    let dry = dispatch_browser_capability(
        &state,
        "browser.batch",
        &json!({
            "batch_op_id": "hp-batch-dry-1",
            "op_seq": 1,
            "control_gen": control_gen,
            "dry_run": true,
            "steps": [{ "tab": tab_id, "ref": opaque_ref, "action": "activate" }],
        }),
    )
    .await?;
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["validated_steps"], 1);
    assert_eq!(dry["steps"].as_array().map(Vec::len), Some(0));
    assert_eq!(state.get_tab(tab_id).await?.mutation_seq, seq_before);

    // Positive: real execution runs step and reports verified receipt.
    let exec_res = dispatch_browser_capability(
        &state,
        "browser.batch",
        &json!({
            "batch_op_id": "hp-batch-exec-1",
            "op_seq": 2,
            "control_gen": control_gen,
            "steps": [{ "tab": tab_id, "ref": opaque_ref, "action": "activate" }],
        }),
    )
    .await?;
    assert_eq!(exec_res["stopped_early"], false);
    assert_eq!(exec_res["steps"][0]["status"], "verified");
    assert!(state.get_tab(tab_id).await?.mutation_seq >= seq_before);

    // Positive: idempotent replay with the same batch_op_id returns verified receipt.
    let replay = dispatch_browser_capability(
        &state,
        "browser.batch",
        &json!({
            "batch_op_id": "hp-batch-exec-1",
            "op_seq": 2,
            "control_gen": control_gen,
            "steps": [{ "tab": tab_id, "ref": opaque_ref, "action": "activate" }],
        }),
    )
    .await?;
    assert_eq!(replay["stopped_early"], false);
    assert_eq!(replay["steps"][0]["status"], "verified");

    // Negative: empty steps rejected.
    let empty_steps = dispatch_browser_capability(
        &state,
        "browser.batch",
        &json!({
            "batch_op_id": "hp-batch-empty",
            "op_seq": 3,
            "control_gen": control_gen,
            "steps": [],
        }),
    )
    .await;
    assert!(empty_steps.is_err(), "expected empty batch to fail");

    // Negative: exceeds MAX_BATCH_STEPS (8).
    let oversized: Vec<Value> = (0..9)
        .map(|_| json!({ "tab": tab_id, "ref": opaque_ref, "action": "activate" }))
        .collect();
    let over_limit = dispatch_browser_capability(
        &state,
        "browser.batch",
        &json!({
            "batch_op_id": "hp-batch-over",
            "op_seq": 4,
            "control_gen": control_gen,
            "steps": oversized,
        }),
    )
    .await;
    assert!(over_limit.is_err(), "expected >8 step batch to fail");

    // Negative: forged opaque_ref rejected.
    let forged = dispatch_browser_capability(
        &state,
        "browser.batch",
        &json!({
            "batch_op_id": "hp-batch-forged",
            "op_seq": 5,
            "control_gen": control_gen,
            "steps": [{ "tab": tab_id, "ref": "deadbeef", "action": "activate" }],
        }),
    )
    .await;
    assert!(forged.is_err(), "expected forged opaque_ref to fail");

    // Negative: missing grant fails closed under default options.
    let restricted = make_restricted_state()?;
    let denied = dispatch_browser_capability(
        &restricted,
        "browser.batch",
        &json!({
            "batch_op_id": "hp-batch-denied",
            "op_seq": 1,
            "control_gen": control_gen,
            "steps": [{ "tab": tab_id, "ref": opaque_ref, "action": "activate" }],
        }),
    )
    .await;
    assert!(denied.is_err(), "expected ungranted batch to fail");

    Ok(())
}

#[tokio::test]
async fn headless_transfer_positive_and_negative() -> TestResult {
    let dir = unique_temp_dir("transfer");
    let uploads_dir = dir.join("uploads");
    std::fs::create_dir_all(&uploads_dir)?;
    let upload_file = uploads_dir.join("approved.txt");
    std::fs::write(&upload_file, b"approved-upload-bytes")?;

    let state = Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions {
            transfer_root: Some(dir.clone()),
            ..BrowserServerOptions::insecure_for_tests()
        },
    )?);

    let payload = b"headless-transfer-payload";
    let b64 = base64_encode(payload);

    // Positive: dry_run stage_and_commit does not commit file.
    let dry = dispatch_browser_capability(
        &state,
        "browser.transfer",
        &json!({
            "action": "stage_and_commit",
            "transfer_id": "hp-tx-dry",
            "filename": "dry.bin",
            "data": b64,
            "encoding": "base64",
            "dry_run": true,
        }),
    )
    .await?;
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["bytes"], payload.len());
    assert!(!dir.join("dry.bin").exists());

    // Positive: real stage_and_commit writes exact decoded bytes to disk.
    let committed = dispatch_browser_capability(
        &state,
        "browser.transfer",
        &json!({
            "action": "stage_and_commit",
            "transfer_id": "hp-tx-commit",
            "filename": "committed.bin",
            "data": b64,
            "encoding": "base64",
        }),
    )
    .await?;
    assert_eq!(committed["bytes"], payload.len());
    let committed_path = committed["path"]
        .as_str()
        .ok_or("transfer commit missing path")?;
    assert_eq!(std::fs::read(committed_path)?, payload);

    // Positive: cancel returns cancelled=true.
    let cancelled = dispatch_browser_capability(
        &state,
        "browser.transfer",
        &json!({
            "action": "cancel",
            "transfer_id": "hp-tx-cancel",
        }),
    )
    .await?;
    assert_eq!(cancelled["cancelled"], true);

    // Positive: check_upload with dry_run validates approved file without storing.
    let checked = dispatch_browser_capability(
        &state,
        "browser.transfer",
        &json!({
            "action": "check_upload",
            "rel_path": "approved.txt",
            "dry_run": true,
        }),
    )
    .await?;
    assert_eq!(checked["dry_run"], true);
    assert_eq!(checked["approved"], true);
    assert_eq!(checked["stored"], false);

    assert_transfer_negatives(&state).await?;
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

async fn assert_transfer_negatives(
    state: &Arc<BrowserServerState<InProcessTestAdapter>>,
) -> TestResult {
    // Negative: invalid base64 payload rejected.
    let bad_b64 = dispatch_browser_capability(
        state,
        "browser.transfer",
        &json!({
            "action": "stage_and_commit",
            "transfer_id": "hp-tx-bad-b64",
            "filename": "bad.bin",
            "data": "!!!not-base64!!!",
            "encoding": "base64",
        }),
    )
    .await;
    assert!(bad_b64.is_err(), "expected invalid base64 to fail");

    // Negative: caller-supplied base_dir rejected on check_upload.
    let bad_base_dir = dispatch_browser_capability(
        state,
        "browser.transfer",
        &json!({
            "action": "check_upload",
            "rel_path": "approved.txt",
            "base_dir": "/tmp",
        }),
    )
    .await;
    assert!(bad_base_dir.is_err(), "expected base_dir override to fail");

    // Negative: path traversal rejected on check_upload.
    let traversal = dispatch_browser_capability(
        state,
        "browser.transfer",
        &json!({
            "action": "check_upload",
            "rel_path": "../escape.txt",
        }),
    )
    .await;
    assert!(traversal.is_err(), "expected path traversal to fail");

    // Negative: unsupported action rejected.
    let bad_action =
        dispatch_browser_capability(state, "browser.transfer", &json!({ "action": "teleport" }))
            .await;
    assert!(bad_action.is_err(), "expected unsupported action to fail");

    // Negative: missing grant fails closed under default options.
    let restricted = make_restricted_state()?;
    let denied = dispatch_browser_capability(
        &restricted,
        "browser.transfer",
        &json!({ "action": "cancel", "transfer_id": "hp-tx-denied" }),
    )
    .await;
    assert!(denied.is_err(), "expected ungranted transfer to fail");
    Ok(())
}

#[tokio::test]
async fn headless_cookies_positive_and_negative() -> TestResult {
    let state = make_state()?;
    let url = "https://cookies.example.test/app";

    // Positive: dry_run set does not persist cookie.
    let dry_set = dispatch_browser_capability(
        &state,
        "browser.cookies",
        &json!({
            "action": "set",
            "url": url,
            "name": "dry_cookie",
            "value": "noop",
            "dry_run": true,
        }),
    )
    .await?;
    assert_eq!(dry_set["dry_run"], true);
    assert_eq!(dry_set["stored"], false);
    let after_dry = dispatch_browser_capability(
        &state,
        "browser.cookies",
        &json!({ "action": "get", "url": url }),
    )
    .await?;
    assert_eq!(after_dry["cookies"].as_array().map(Vec::len), Some(0));

    // Positive: set regular and httpOnly cookies, verify read + redaction.
    let set_pub = dispatch_browser_capability(
        &state,
        "browser.cookies",
        &json!({
            "action": "set",
            "url": url,
            "name": "session_id",
            "value": "abc123",
            "http_only": false,
            "same_site": "lax",
        }),
    )
    .await?;
    assert_eq!(set_pub["stored"], true);

    let set_secret = dispatch_browser_capability(
        &state,
        "browser.cookies",
        &json!({
            "action": "set",
            "url": url,
            "name": "auth_secret",
            "value": "topsecret",
            "http_only": true,
            "same_site": "strict",
        }),
    )
    .await?;
    assert_eq!(set_secret["stored"], true);

    let got = dispatch_browser_capability(
        &state,
        "browser.cookies",
        &json!({ "action": "get", "url": url }),
    )
    .await?;
    let cookies = got["cookies"].as_array().ok_or("missing cookies array")?;
    assert_eq!(cookies.len(), 2);
    let pub_c = cookies
        .iter()
        .find(|c| c["name"] == "session_id")
        .ok_or("missing session_id cookie")?;
    assert_eq!(pub_c["value"], "abc123");
    assert_eq!(pub_c["redacted"], false);
    let sec_c = cookies
        .iter()
        .find(|c| c["name"] == "auth_secret")
        .ok_or("missing auth_secret cookie")?;
    assert_eq!(sec_c["value"], "[REDACTED]");
    assert_eq!(sec_c["redacted"], true);

    assert_cookies_clear(&state, url).await?;
    assert_cookies_negatives(&state, url).await?;
    Ok(())
}

async fn assert_cookies_clear(
    state: &Arc<BrowserServerState<InProcessTestAdapter>>,
    url: &str,
) -> TestResult {
    // Positive: dry_run clear removes zero entries.
    let dry_clear = dispatch_browser_capability(
        state,
        "browser.cookies",
        &json!({ "action": "clear", "url": url, "dry_run": true }),
    )
    .await?;
    assert_eq!(dry_clear["dry_run"], true);
    assert_eq!(dry_clear["removed"], 0);

    // Positive: clear single cookie by name, then clear remaining origin cookies.
    let clear_one = dispatch_browser_capability(
        state,
        "browser.cookies",
        &json!({ "action": "clear", "url": url, "name": "session_id" }),
    )
    .await?;
    assert_eq!(clear_one["removed"], 1);
    let clear_all = dispatch_browser_capability(
        state,
        "browser.cookies",
        &json!({ "action": "clear", "url": url }),
    )
    .await?;
    assert_eq!(clear_all["removed"], 1);
    let final_get = dispatch_browser_capability(
        state,
        "browser.cookies",
        &json!({ "action": "get", "url": url }),
    )
    .await?;
    assert_eq!(final_get["cookies"].as_array().map(Vec::len), Some(0));
    Ok(())
}

async fn assert_cookies_negatives(
    state: &Arc<BrowserServerState<InProcessTestAdapter>>,
    url: &str,
) -> TestResult {
    // Negative: invalid scheme rejected.
    let bad_scheme = dispatch_browser_capability(
        state,
        "browser.cookies",
        &json!({ "action": "get", "url": "ftp://cookies.example.test/" }),
    )
    .await;
    assert!(bad_scheme.is_err(), "expected ftp scheme to fail");

    // Negative: invalid same_site rejected.
    let bad_same_site = dispatch_browser_capability(
        state,
        "browser.cookies",
        &json!({
            "action": "set",
            "url": url,
            "name": "x",
            "value": "y",
            "same_site": "invalid",
        }),
    )
    .await;
    assert!(bad_same_site.is_err(), "expected invalid same_site to fail");

    // Negative: unsupported action rejected.
    let bad_action = dispatch_browser_capability(
        state,
        "browser.cookies",
        &json!({ "action": "dump_all", "url": url }),
    )
    .await;
    assert!(bad_action.is_err(), "expected unsupported action to fail");

    // Negative: missing grant fails closed under default options.
    let restricted = make_restricted_state()?;
    let denied = dispatch_browser_capability(
        &restricted,
        "browser.cookies",
        &json!({ "action": "set", "url": url, "name": "k", "value": "v" }),
    )
    .await;
    assert!(denied.is_err(), "expected ungranted cookie write to fail");
    Ok(())
}

#[tokio::test]
async fn headless_undo_positive_and_negative() -> TestResult {
    let state = make_state()?;
    let opened = dispatch_browser_capability(
        &state,
        "browser.open",
        &json!({ "url": "https://example.test/undo-start" }),
    )
    .await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("open missing tab_id")?;
    let open_token = opened["undo_token"]
        .as_str()
        .ok_or("open missing undo_token")?
        .to_owned();

    let navigated = dispatch_browser_capability(
        &state,
        "browser.navigate",
        &json!({ "tab_id": tab_id, "url": "https://example.test/undo-second" }),
    )
    .await?;
    let nav_token = navigated["undo_token"]
        .as_str()
        .ok_or("navigate missing undo_token")?
        .to_owned();

    // Positive: dry_run does not consume token or revert navigation.
    let dry = dispatch_browser_capability(
        &state,
        "browser.undo",
        &json!({ "undo_token": nav_token, "dry_run": true }),
    )
    .await?;
    assert_eq!(dry["dry_run"], true);
    assert_eq!(state.get_tab(tab_id).await?.url, "https://example.test/undo-second");

    // Positive: undo navigate restores previous URL.
    let undone_nav = dispatch_browser_capability(
        &state,
        "browser.undo",
        &json!({ "undo_token": nav_token }),
    )
    .await?;
    assert_eq!(undone_nav["undone"], true);
    assert_eq!(undone_nav["kind"], "navigate");
    assert_eq!(undone_nav["url"], "https://example.test/undo-start");
    assert_eq!(state.get_tab(tab_id).await?.url, "https://example.test/undo-start");

    // Negative: already-consumed token is rejected on replay.
    let replayed = dispatch_browser_capability(
        &state,
        "browser.undo",
        &json!({ "undo_token": nav_token }),
    )
    .await;
    assert!(replayed.is_err(), "expected replayed undo_token to fail");

    // Positive: undo open closes the tab and removes it from browser.tabs.
    let undone_open = dispatch_browser_capability(
        &state,
        "browser.undo",
        &json!({ "undo_token": open_token }),
    )
    .await?;
    assert_eq!(undone_open["undone"], true);
    assert_eq!(undone_open["kind"], "open");
    assert_eq!(undone_open["closed"], true);
    assert!(state.get_tab(tab_id).await.is_err());

    // Negative: invalid/unknown token rejected.
    let invalid = dispatch_browser_capability(
        &state,
        "browser.undo",
        &json!({ "undo_token": "undo-nonexistent" }),
    )
    .await;
    assert!(invalid.is_err(), "expected invalid undo_token to fail");

    // Negative: missing grant fails closed under default options.
    let restricted = make_restricted_state()?;
    let restricted_token = restricted.record_undo(1, "open", None)?;
    let denied = dispatch_browser_capability(
        &restricted,
        "browser.undo",
        &json!({ "undo_token": restricted_token }),
    )
    .await;
    assert!(denied.is_err(), "expected ungranted undo to fail");

    Ok(())
}
