//! Integration tests for Wave 5 Priority 2–4 domains (frames, devtools, diagnostics, extensions).

use std::collections::BTreeMap;
use std::sync::Arc;

use axp_browser_host::{
    ActorContext, BrowserServerOptions, BrowserServerState, BrowserStateProvider, ExecOptions,
    InProcessTestAdapter, dispatch_browser_capability,
};
use axp_browser_proto::DevToolsSnapshot;
use axp_core::StateProvider;
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn make_state() -> TestResult<Arc<BrowserServerState<InProcessTestAdapter>>> {
    Ok(Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions::insecure_for_tests(),
    )?))
}

fn frame_map_from_json(value: &Value) -> TestResult<BTreeMap<u64, (u64, u64)>> {
    let arr = value["frames"]
        .as_array()
        .ok_or("expected `frames` array in state://browser/frames")?;
    let mut map = BTreeMap::new();
    for item in arr {
        let frame_id = item["frame_id"].as_u64().ok_or("missing frame_id")?;
        let tab_id = item["tab_id"].as_u64().ok_or("missing tab_id")?;
        let epoch = item["document_epoch"]
            .as_u64()
            .ok_or("missing document_epoch")?;
        map.insert(frame_id, (tab_id, epoch));
    }
    Ok(map)
}

#[tokio::test]
async fn frames_list_and_state_uri_reflect_real_frame_tree() -> TestResult {
    let state = make_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));
    let human = ActorContext::Human;
    let opts = ExecOptions::default();

    let tab1 = state
        .commands()
        .create_tab(&human, 1, None, "https://example.test/f1", &opts)
        .await?;
    let tab2 = state
        .commands()
        .create_tab(&human, 1, None, "https://example.test/f2", &opts)
        .await?;

    let frames = state.commands().list_frames(None)?;
    assert_eq!(frames.len(), 2);

    let state_entry = provider
        .read("state://browser/frames")
        .ok_or("missing state://browser/frames")?;
    assert_eq!(state_entry.value["total_count"].as_u64(), Some(2));
    let uri_map = frame_map_from_json(&state_entry.value)?;

    for f in &frames {
        assert_eq!(
            uri_map.get(&f.frame_id),
            Some(&(f.tab_id, f.document_epoch))
        );
    }
    assert!(frames.iter().any(|f| f.tab_id == tab1.tab_id));
    assert!(frames.iter().any(|f| f.tab_id == tab2.tab_id));

    let filtered = state.commands().list_frames(Some(tab1.tab_id))?;
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].tab_id, tab1.tab_id);

    let _closed = state
        .commands()
        .close_tab(&human, tab2.tab_id, &opts)
        .await?;
    let frames_after = state.commands().list_frames(None)?;
    assert_eq!(frames_after.len(), 1);
    assert_eq!(frames_after[0].tab_id, tab1.tab_id);

    let entry_after = provider
        .read("state://browser/frames")
        .ok_or("missing state://browser/frames after close")?;
    assert_eq!(entry_after.value["total_count"].as_u64(), Some(1));
    Ok(())
}

#[tokio::test]
async fn devtools_query_delegates_to_real_engine_adapter() -> TestResult {
    let state = make_state()?;
    let human = ActorContext::Human;
    let opts = ExecOptions::default();

    let tab = state
        .commands()
        .create_tab(&human, 1, None, "https://example.test/dt", &opts)
        .await?;

    let direct = state.commands().query_devtools(tab.tab_id).await?;
    let cap_val = dispatch_browser_capability(
        &state,
        "browser.devtools",
        &json!({ "action": "snapshot", "tab_id": tab.tab_id }),
    )
    .await?;
    let from_cap: DevToolsSnapshot = serde_json::from_value(cap_val)?;
    assert_eq!(from_cap.url, direct.url);
    assert_eq!(from_cap.title, direct.title);
    assert_eq!(from_cap.perf, direct.perf);

    let missing_tab_id = 999_999_u64;
    assert!(
        state
            .commands()
            .query_devtools(missing_tab_id)
            .await
            .is_err()
    );
    assert!(
        dispatch_browser_capability(
            &state,
            "browser.devtools",
            &json!({ "action": "snapshot", "tab_id": missing_tab_id }),
        )
        .await
        .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn diagnostics_reports_real_live_counts_and_sandbox_status() -> TestResult {
    let state = make_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));
    let human = ActorContext::Human;
    let opts = ExecOptions::default();

    let _tab = state
        .commands()
        .create_tab(&human, 1, None, "https://example.test/diag", &opts)
        .await?;

    let expected_tabs = state.commands().list_tabs(None).await.len();
    let expected_frames = state.commands().list_frames(None)?.len();

    let summary = state.commands().diagnostics_summary().await?;
    assert_eq!(summary.live_tab_count, expected_tabs);
    assert_eq!(summary.frame_count, expected_frames);
    assert_eq!(summary.presentation_mode, "headless_virtual");

    let cap_val = dispatch_browser_capability(
        &state,
        "browser.diagnostics",
        &json!({ "action": "summary" }),
    )
    .await?;
    assert_eq!(
        cap_val["live_tab_count"].as_u64(),
        Some(expected_tabs as u64)
    );
    assert_eq!(
        cap_val["frame_count"].as_u64(),
        Some(expected_frames as u64)
    );
    assert!(cap_val.get("pids").is_none());

    let state_entry = provider
        .read("state://browser/diagnostics")
        .ok_or("missing state://browser/diagnostics")?;
    assert_eq!(
        state_entry.value["live_tab_count"].as_u64(),
        Some(expected_tabs as u64)
    );
    assert_eq!(
        state_entry.value["frame_count"].as_u64(),
        Some(expected_frames as u64)
    );
    assert!(state_entry.value.get("pids").is_none());
    Ok(())
}

#[tokio::test]
async fn extensions_list_and_state_uri_read_real_subsystems() -> TestResult {
    let state = make_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));

    let direct = state.commands().list_extensions()?;
    let cap_val =
        dispatch_browser_capability(&state, "browser.extensions", &json!({ "action": "list" }))
            .await?;
    let cap_arr = cap_val["extensions"]
        .as_array()
        .ok_or("expected `extensions` array in browser.extensions response")?;
    assert_eq!(cap_arr.len(), direct.len());
    assert_eq!(cap_val["total_count"].as_u64(), Some(direct.len() as u64));

    let state_entry = provider
        .read("state://browser/extensions")
        .ok_or("missing state://browser/extensions")?;
    let state_arr = state_entry.value["extensions"]
        .as_array()
        .ok_or("expected `extensions` array in state://browser/extensions")?;
    assert_eq!(state_arr.len(), direct.len());
    assert_eq!(
        state_entry.value["total_count"].as_u64(),
        Some(direct.len() as u64)
    );
    Ok(())
}

#[tokio::test]
async fn unimplemented_debugger_pause_and_social_remain_rejected() -> TestResult {
    let state = make_state()?;

    for cap in ["browser.devtools.debugger_pause", "browser.social.post"] {
        let res = dispatch_browser_capability(&state, cap, &json!({})).await;
        assert!(
            res.is_err(),
            "unimplemented capability `{cap}` must remain rejected"
        );
    }
    Ok(())
}
