//! Containment tests verifying disconnected daily/ui surfaces stay quarantined.

use std::collections::BTreeSet;
use std::sync::Arc;

use axp_browser_host::{
    BROWSER_CAPABILITIES, BrowserServerOptions, BrowserServerState, BrowserStateProvider,
    InProcessTestAdapter, build_browser_provider, dispatch_browser_capability,
};
use axp_core::{Provider, StateProvider};
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const EXPECTED_REAL_CAPABILITIES: [&str; 40] = [
    "browser.open",
    "browser.observe",
    "browser.find",
    "browser.query",
    "browser.act",
    "browser.batch",
    "browser.wait",
    "browser.close",
    "browser.control",
    "browser.transfer",
    "browser.capture",
    "browser.navigate",
    "browser.tabs",
    "browser.cookies",
    "browser.undo",
    "browser.windows",
    "browser.bookmarks",
    "browser.history",
    "browser.downloads",
    "browser.permissions",
    "browser.profiles",
    "browser.settings",
    "browser.frames",
    "browser.devtools",
    "browser.diagnostics",
    "browser.extensions",
    "browser.tab_groups",
    "browser.workspaces",
    "browser.privacy",
    "browser.credentials",
    "browser.lifecycle",
    "browser.prompts",
    "browser.sync",
    "browser.ai",
    "browser.recovery",
    "browser.ui.chrome_controls_list",
    "browser.ui.chrome_control_invoke",
    "browser.ui.shortcut_invoke",
    "browser.ui.menu_list",
    "browser.ui.menu_invoke",
];

const QUARANTINED_CAPABILITIES: [&str; 4] = [
    "browser.tabs.create",
    "browser.downloads.start",
    "browser.capture.screenshot_viewport",
    "browser.devtools.debugger_pause",
];

const QUARANTINED_STATE_URIS: [&str; 12] = [
    "state://browser/tabs_meta",
    "state://browser/search_engines",
    "state://browser/devtools",
    "state://browser/clipboard",
    "state://browser/dialogs",
    "state://browser/media",
    "state://browser/reading_list",
    "state://browser/privacy",
    "state://browser/auth",
    "state://browser/prompts",
    "state://browser/ai",
    "state://browser/lifecycle",
];

#[test]
fn provider_exposes_only_31_real_capabilities() -> TestResult {
    let state = Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions::insecure_for_tests(),
    )?);
    let provider = build_browser_provider(state)?;
    let registered: BTreeSet<String> = provider
        .index()?
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    let expected: BTreeSet<String> = EXPECTED_REAL_CAPABILITIES
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    let const_set: BTreeSet<String> = BROWSER_CAPABILITIES
        .iter()
        .map(|name| (*name).to_owned())
        .collect();

    assert_eq!(const_set, expected);
    assert_eq!(registered, expected);
    Ok(())
}

#[tokio::test]
async fn direct_dispatch_and_batch_reject_quarantined_capabilities() -> TestResult {
    let state = Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions::insecure_for_tests(),
    )?);

    for cap in QUARANTINED_CAPABILITIES {
        let direct = dispatch_browser_capability(&state, cap, &json!({})).await;
        assert!(
            direct.is_err(),
            "direct dispatch unexpectedly accepted quarantined capability `{cap}`"
        );

        let batch = dispatch_browser_capability(
            &state,
            "browser.batch",
            &json!({
                "batch_op_id": format!("quarantine-{cap}"),
                "op_seq": 1,
                "control_gen": 0,
                "steps": [{
                    "tab": 1,
                    "ref": "00",
                    "action": cap,
                }],
            }),
        )
        .await;
        assert!(
            batch.is_err(),
            "browser.batch unexpectedly accepted quarantined capability `{cap}`"
        );
    }
    Ok(())
}

#[test]
fn state_provider_hides_quarantined_uris() -> TestResult {
    let state = Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions::insecure_for_tests(),
    )?);
    let provider = BrowserStateProvider::new(state);
    let listed: BTreeSet<String> = provider.list(None).into_iter().map(|s| s.uri).collect();

    for uri in QUARANTINED_STATE_URIS {
        assert!(!listed.contains(uri), "list() exposed quarantined `{uri}`");
        assert!(
            provider.read(uri).is_none(),
            "read() exposed quarantined `{uri}`"
        );
    }
    Ok(())
}

#[tokio::test]
async fn closing_newest_tab_increments_tabs_uri_revision() -> TestResult {
    let state = Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions::insecure_for_tests(),
    )?);
    let provider = BrowserStateProvider::new(Arc::clone(&state));

    let _t1 = dispatch_browser_capability(
        &state,
        "browser.open",
        &json!({ "url": "https://example.test/one" }),
    )
    .await?;
    let t2 = dispatch_browser_capability(
        &state,
        "browser.open",
        &json!({ "url": "https://example.test/two" }),
    )
    .await?;
    let t2_id = t2["tab_id"]
        .as_u64()
        .ok_or("missing tab_id for second tab")?;

    let list_rev_before = provider
        .list(Some("state://browser/tabs"))
        .into_iter()
        .find(|s| s.uri == "state://browser/tabs")
        .map(|s| s.revision)
        .ok_or("missing state://browser/tabs in list before close")?;
    let read_rev_before = provider
        .read("state://browser/tabs")
        .map(|e| e.revision)
        .ok_or("missing state://browser/tabs in read before close")?;

    let _closed =
        dispatch_browser_capability(&state, "browser.close", &json!({ "tab_id": t2_id })).await?;

    let list_rev_after = provider
        .list(Some("state://browser/tabs"))
        .into_iter()
        .find(|s| s.uri == "state://browser/tabs")
        .map(|s| s.revision)
        .ok_or("missing state://browser/tabs in list after close")?;
    let read_rev_after = provider
        .read("state://browser/tabs")
        .map(|e| e.revision)
        .ok_or("missing state://browser/tabs in read after close")?;

    assert!(
        list_rev_after > list_rev_before,
        "list() revision regressed or stalled: before={list_rev_before}, after={list_rev_after}"
    );
    assert!(
        read_rev_after > read_rev_before,
        "read() revision regressed or stalled: before={read_rev_before}, after={read_rev_after}"
    );
    Ok(())
}
