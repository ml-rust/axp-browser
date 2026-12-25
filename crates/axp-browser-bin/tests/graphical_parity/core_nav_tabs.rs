//! Graphical parity tests for navigation, tabs, lifecycle, undo, control, transfer, and capture:
//! `browser.open`, `browser.navigate`, `browser.tabs`, `browser.close`,
//! `browser.undo`, `browser.control`, `browser.transfer`, `browser.capture`.

use axp_browser_host::{ActorContext, ExecOptions};
use axp_browser_proto::{
    BROWSER_CAPTURE, BROWSER_CLOSE, BROWSER_CONTROL, BROWSER_NAVIGATE, BROWSER_OPEN, BROWSER_TABS,
    BROWSER_TRANSFER, BROWSER_UNDO,
};
use serde_json::json;

use super::{ParityHarness, TestResult};

#[tokio::test]
async fn open_navigate_tabs_undo_and_close_match_desktop_and_state_snapshots() -> TestResult {
    let mut h = ParityHarness::new()?;

    // browser.open
    let opened = h
        .call(BROWSER_OPEN, json!({ "url": "https://example.test/start" }))
        .await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("missing tab_id")?;

    let (desktop_tabs, active_id) = h.state.desktop_tabs_snapshot();
    assert_eq!(active_id, Some(tab_id));
    assert!(
        desktop_tabs
            .iter()
            .any(|(id, _, url)| *id == tab_id && url == "https://example.test/start")
    );
    let tabs_snap = h.snapshot_json("state://browser/tabs").await?;
    assert_eq!(tabs_snap["active_tab_id"].as_u64(), Some(tab_id));

    // Negative: browser.open rejects invalid URL
    assert!(
        h.call(BROWSER_OPEN, json!({ "url": "not-a-valid-url" }))
            .await
            .is_err()
    );

    // browser.navigate
    let navigated = h
        .call(
            BROWSER_NAVIGATE,
            json!({ "tab_id": tab_id, "url": "https://example.test/next" }),
        )
        .await?;
    let undo_token = navigated["undo_token"]
        .as_str()
        .ok_or("missing undo_token on navigate")?
        .to_owned();
    let (desktop_tabs, _) = h.state.desktop_tabs_snapshot();
    assert!(
        desktop_tabs
            .iter()
            .any(|(id, _, url)| *id == tab_id && url == "https://example.test/next")
    );
    let tabs_snap = h.snapshot_json("state://browser/tabs").await?;
    assert_eq!(
        tabs_snap["tabs"][0]["url"].as_str(),
        Some("https://example.test/next")
    );

    // browser.undo dry_run then real revert
    let dry = h
        .call(
            BROWSER_UNDO,
            json!({ "undo_token": undo_token, "dry_run": true }),
        )
        .await?;
    assert_eq!(dry["dry_run"].as_bool(), Some(true));
    assert_eq!(dry["would_undo"].as_bool(), Some(true));
    let undone = h
        .call(BROWSER_UNDO, json!({ "undo_token": undo_token }))
        .await?;
    assert_eq!(undone["undone"].as_bool(), Some(true));
    let (desktop_tabs, _) = h.state.desktop_tabs_snapshot();
    assert!(
        desktop_tabs
            .iter()
            .any(|(id, _, url)| *id == tab_id && url == "https://example.test/start")
    );
    // Negative: consumed undo_token fails closed
    assert!(
        h.call(BROWSER_UNDO, json!({ "undo_token": undo_token }))
            .await
            .is_err()
    );

    // browser.tabs list + new + switch + close
    let listed = h.call(BROWSER_TABS, json!({ "action": "list" })).await?;
    assert_eq!(listed["tabs"].as_array().map(Vec::len), Some(1));
    let second = h
        .call(
            BROWSER_TABS,
            json!({ "action": "new", "url": "https://example.test/two" }),
        )
        .await?;
    let tab2_id = second["tab_id"].as_u64().ok_or("missing second tab_id")?;
    let _switched = h
        .call(
            BROWSER_TABS,
            json!({ "action": "switch", "tab_id": tab_id }),
        )
        .await?;
    assert_eq!(h.state.active_tab_id(1), Some(tab_id));

    // Negative: switching to nonexistent tab fails
    assert!(
        h.call(
            BROWSER_TABS,
            json!({ "action": "switch", "tab_id": 999_999 })
        )
        .await
        .is_err()
    );

    // browser.close
    let _closed = h.call(BROWSER_CLOSE, json!({ "tab_id": tab2_id })).await?;
    let (desktop_tabs, _) = h.state.desktop_tabs_snapshot();
    assert_eq!(desktop_tabs.len(), 1);
    assert_eq!(desktop_tabs[0].0, tab_id);
    // Negative: closing already-closed tab fails
    assert!(
        h.call(BROWSER_CLOSE, json!({ "tab_id": tab2_id }))
            .await
            .is_err()
    );

    let events = h.drain_events();
    ParityHarness::assert_state_changed(&events, "state://browser/ui");
    Ok(())
}

#[tokio::test]
async fn control_transfer_and_capture_parity_with_authoritative_state() -> TestResult {
    let h = ParityHarness::new()?;
    let opened = h
        .call(BROWSER_OPEN, json!({ "url": "https://example.test/ctrl" }))
        .await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("missing tab_id")?;

    // browser.control handover -> human -> resume -> agent
    let handover = h
        .call(
            BROWSER_CONTROL,
            json!({ "tab_id": tab_id, "action": "request_control" }),
        )
        .await?;
    assert_eq!(handover["owner"].as_str(), Some("human"));
    let tab_after_take = h.state.get_tab(tab_id).await?;
    assert_eq!(
        tab_after_take.arbiter.owner(),
        axp_browser_proto::ControlOwner::Human
    );

    let resumed = h
        .call(
            BROWSER_CONTROL,
            json!({ "tab_id": tab_id, "action": "resume" }),
        )
        .await?;
    assert_eq!(resumed["owner"].as_str(), Some("agent"));
    assert!(
        h.call(
            BROWSER_CONTROL,
            json!({ "tab_id": 999_999, "action": "request_control" })
        )
        .await
        .is_err()
    );

    // browser.transfer stage_and_commit (dry_run + real) -> negative invalid base64
    let dry_tx = h
        .call(
            BROWSER_TRANSFER,
            json!({
                "action": "stage_and_commit",
                "profile_id": "default",
                "transfer_id": "tx-parity-dry",
                "filename": "note.txt",
                "data": "aGVsbG8=",
                "encoding": "base64",
                "dry_run": true,
            }),
        )
        .await?;
    assert_eq!(dry_tx["dry_run"].as_bool(), Some(true));
    let committed = h
        .call(
            BROWSER_TRANSFER,
            json!({
                "action": "stage_and_commit",
                "profile_id": "default",
                "transfer_id": "tx-parity-1",
                "filename": "note.txt",
                "data": "aGVsbG8=",
                "encoding": "base64",
            }),
        )
        .await?;
    assert_eq!(committed["bytes"].as_u64(), Some(5));
    assert!(
        h.call(
            BROWSER_TRANSFER,
            json!({
                "action": "stage_and_commit",
                "profile_id": "default",
                "transfer_id": "tx-parity-bad",
                "filename": "bad.txt",
                "data": "!!!not-base64!!!",
                "encoding": "base64",
            }),
        )
        .await
        .is_err()
    );

    Ok(())
}

#[tokio::test]
async fn capture_and_command_layer_parity_with_authoritative_state() -> TestResult {
    let h = ParityHarness::new()?;
    let opened = h
        .call(BROWSER_OPEN, json!({ "url": "https://example.test/cap" }))
        .await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("missing tab_id")?;

    // browser.capture viewport + negative invalid scale
    let captured = h
        .call(
            BROWSER_CAPTURE,
            json!({ "tab_id": tab_id, "target": "viewport", "format": "png", "scale": 1.0 }),
        )
        .await?;
    assert!(captured["digest_hex"].as_str().is_some());
    assert!(
        h.call(
            BROWSER_CAPTURE,
            json!({ "tab_id": tab_id, "target": "viewport", "format": "png", "scale": 99.0 })
        )
        .await
        .is_err()
    );

    // Command-layer parity check on tab creation
    let cmd_tab = h
        .state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "https://example.test/cmd",
            &ExecOptions::default(),
        )
        .await?;
    let tabs_snap = h.snapshot_json("state://browser/tabs").await?;
    assert_eq!(tabs_snap["active_tab_id"].as_u64(), Some(cmd_tab.tab_id));
    Ok(())
}
