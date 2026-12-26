//! Graphical parity tests for bookmarks, history, tab groups, and workspaces:
//! `browser.bookmarks`, `browser.history`, `browser.tab_groups`, `browser.workspaces`.

use axp_browser_proto::{
    BROWSER_BOOKMARKS, BROWSER_HISTORY, BROWSER_OPEN, BROWSER_TAB_GROUPS, BROWSER_WORKSPACES,
};
use serde_json::json;

use super::{ParityHarness, TestResult};

#[tokio::test]
async fn bookmarks_and_history_match_snapshots_and_events() -> TestResult {
    let mut h = ParityHarness::new()?;

    // browser.bookmarks add -> snapshot -> remove -> negative duplicate/missing
    let added = h
        .call(
            BROWSER_BOOKMARKS,
            json!({
                "action": "add",
                "url": "https://example.test/bm",
                "title": "Parity Bookmark",
            }),
        )
        .await?;
    let bm_id = added["id"]
        .as_str()
        .ok_or("missing bookmark id")?
        .to_owned();
    let bm_snap = h.snapshot_json("state://browser/bookmarks").await?;
    assert!(
        bm_snap["bookmarks"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|b| b["id"].as_str() == Some(&bm_id)))
    );
    let _removed = h
        .call(
            BROWSER_BOOKMARKS,
            json!({ "action": "remove", "id": bm_id }),
        )
        .await?;
    let missing_rm = h
        .call(
            BROWSER_BOOKMARKS,
            json!({ "action": "remove", "id": "missing-bm-id" }),
        )
        .await?;
    assert_eq!(missing_rm["removed"].as_bool(), Some(false));
    assert!(
        h.call(
            BROWSER_BOOKMARKS,
            json!({ "action": "add", "title": "No URL" }),
        )
        .await
        .is_err()
    );

    // browser.navigate records visit in browser.history -> list -> clear
    let opened = h
        .call(BROWSER_OPEN, json!({ "url": "https://example.test/start" }))
        .await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("missing tab_id")?;
    let _nav = h
        .call(
            axp_browser_proto::BROWSER_NAVIGATE,
            json!({ "tab_id": tab_id, "url": "https://example.test/hist" }),
        )
        .await?;
    let hist = h.call(BROWSER_HISTORY, json!({ "action": "list" })).await?;
    assert!(hist["entries"].as_array().is_some_and(|arr| {
        arr.iter()
            .any(|e| e["url"].as_str() == Some("https://example.test/hist"))
    }));
    let hist_snap = h.snapshot_json("state://browser/history").await?;
    assert!(hist_snap["total_count"].as_u64().unwrap_or(0) >= 1);
    let _cleared = h
        .call(BROWSER_HISTORY, json!({ "action": "clear" }))
        .await?;
    let hist_after = h.snapshot_json("state://browser/history").await?;
    assert_eq!(hist_after["total_count"].as_u64(), Some(0));

    let events = h.drain_events();
    ParityHarness::assert_state_changed(&events, "state://browser/bookmarks");
    Ok(())
}

#[tokio::test]
async fn tab_groups_and_workspaces_match_snapshots_and_events() -> TestResult {
    let mut h = ParityHarness::new()?;
    let opened = h
        .call(BROWSER_OPEN, json!({ "url": "https://example.test/grp" }))
        .await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("missing tab_id")?;

    // browser.tab_groups create -> snapshot -> negative nonexistent tab_id
    assert!(
        h.call(
            BROWSER_TAB_GROUPS,
            json!({ "action": "create", "title": "Ghost", "tab_ids": [999_999] }),
        )
        .await
        .is_err()
    );
    let grp = h
        .call(
            BROWSER_TAB_GROUPS,
            json!({
                "action": "create",
                "title": "Research",
                "color": "green",
                "tab_ids": [tab_id],
                "window_id": 1,
            }),
        )
        .await?;
    let grp_id = grp["id"].as_str().ok_or("missing group id")?.to_owned();
    let grp_snap = h.snapshot_json("state://browser/tab_groups").await?;
    assert_eq!(grp_snap["total_count"].as_u64(), Some(1));
    assert_eq!(
        grp_snap["tab_groups"][0]["id"].as_str(),
        Some(grp_id.as_str())
    );

    // browser.workspaces create -> switch -> snapshot -> negative missing id
    let ws = h
        .call(
            BROWSER_WORKSPACES,
            json!({ "action": "create", "name": "Work" }),
        )
        .await?;
    let ws_id = ws["id"].as_str().ok_or("missing workspace id")?.to_owned();
    let switched = h
        .call(
            BROWSER_WORKSPACES,
            json!({ "action": "switch", "id": ws_id }),
        )
        .await?;
    assert_eq!(switched["active"].as_bool(), Some(true));
    let ws_snap = h.snapshot_json("state://browser/workspaces").await?;
    assert!(ws_snap["workspaces"].as_array().is_some_and(|arr| {
        arr.iter()
            .any(|w| w["id"].as_str() == Some(&ws_id) && w["active"].as_bool() == Some(true))
    }));
    assert!(
        h.call(
            BROWSER_WORKSPACES,
            json!({ "action": "switch", "id": "ws-missing" }),
        )
        .await
        .is_err()
    );

    let events = h.drain_events();
    ParityHarness::assert_state_changed(&events, "state://browser/tab_groups");
    ParityHarness::assert_state_changed(&events, "state://browser/workspaces");
    Ok(())
}
