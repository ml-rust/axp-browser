//! Integration tests for the Wave 7 real-domain capabilities:
//! `browser.tab_groups`, `browser.workspaces`, `browser.control`,
//! `browser.privacy`, `browser.credentials`, and `browser.lifecycle`.

use std::sync::Arc;

use axp_browser_host::{
    BrowserServerOptions, BrowserServerState, BrowserStateProvider, CredentialVault,
    InProcessTestAdapter, dispatch_browser_capability,
};
use axp_core::StateProvider;
use serde_json::json;
use zeroize::Zeroizing;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn test_state() -> TestResult<Arc<BrowserServerState<InProcessTestAdapter>>> {
    let state = Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions::insecure_for_tests(),
    )?);
    let key = Zeroizing::new([0x42u8; 32]);
    let vault = Arc::new(CredentialVault::in_memory(key)?);
    state.subsystems().set_vault(Some(vault))?;
    Ok(state)
}

#[tokio::test]
async fn tab_groups_validate_live_tabs_and_update_state_uri() -> TestResult {
    let state = test_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));

    let bad = dispatch_browser_capability(
        &state,
        "browser.tab_groups",
        &json!({
            "action": "create",
            "title": "Ghost",
            "tab_ids": [999_999],
        }),
    )
    .await;
    assert!(
        bad.is_err(),
        "tab group creation must reject nonexistent tab_id"
    );

    let opened = dispatch_browser_capability(
        &state,
        "browser.open",
        &json!({ "url": "https://example.test/group" }),
    )
    .await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("missing tab_id")?;

    let created = dispatch_browser_capability(
        &state,
        "browser.tab_groups",
        &json!({
            "action": "create",
            "title": "Research",
            "color": "green",
            "tab_ids": [tab_id],
            "window_id": 1,
        }),
    )
    .await?;
    let group_id = created["id"].as_str().ok_or("missing group id")?;

    let state_entry = provider
        .read("state://browser/tab_groups")
        .ok_or("missing state://browser/tab_groups")?;
    assert_eq!(state_entry.value["total_count"].as_u64(), Some(1));
    assert_eq!(
        state_entry.value["tab_groups"][0]["id"].as_str(),
        Some(group_id)
    );

    let updated = dispatch_browser_capability(
        &state,
        "browser.tab_groups",
        &json!({
            "action": "update",
            "id": group_id,
            "collapsed": true,
        }),
    )
    .await?;
    assert_eq!(updated["collapsed"].as_bool(), Some(true));

    let deleted = dispatch_browser_capability(
        &state,
        "browser.tab_groups",
        &json!({ "action": "delete", "id": group_id }),
    )
    .await?;
    assert_eq!(deleted["removed"].as_bool(), Some(true));
    Ok(())
}

#[tokio::test]
async fn workspaces_create_list_switch_update_state_uri() -> TestResult {
    let state = test_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));

    let opened = dispatch_browser_capability(
        &state,
        "browser.open",
        &json!({ "url": "https://example.test/ws" }),
    )
    .await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("missing tab_id")?;

    let ws1 = dispatch_browser_capability(
        &state,
        "browser.workspaces",
        &json!({
            "action": "create",
            "name": "Primary",
            "tab_ids": [tab_id],
        }),
    )
    .await?;
    let ws1_id = ws1["id"].as_str().ok_or("missing ws1 id")?;

    let ws2 = dispatch_browser_capability(
        &state,
        "browser.workspaces",
        &json!({
            "action": "create",
            "name": "Reading",
        }),
    )
    .await?;
    let ws2_id = ws2["id"].as_str().ok_or("missing ws2 id")?;

    let switched = dispatch_browser_capability(
        &state,
        "browser.workspaces",
        &json!({ "action": "switch", "id": ws2_id }),
    )
    .await?;
    assert_eq!(switched["active"].as_bool(), Some(true));

    let list =
        dispatch_browser_capability(&state, "browser.workspaces", &json!({ "action": "list" }))
            .await?;
    assert_eq!(list["total_count"].as_u64(), Some(2));

    let state_entry = provider
        .read("state://browser/workspaces")
        .ok_or("missing state://browser/workspaces")?;
    let items = state_entry.value["workspaces"]
        .as_array()
        .ok_or("workspaces not array")?;
    assert_eq!(items.len(), 2);
    assert!(
        items
            .iter()
            .any(|item| item["id"].as_str() == Some(ws2_id)
                && item["active"].as_bool() == Some(true))
    );
    assert!(
        items
            .iter()
            .any(|item| item["id"].as_str() == Some(ws1_id)
                && item["active"].as_bool() == Some(false))
    );
    Ok(())
}

#[tokio::test]
async fn control_handover_and_resume_transition_arbiter() -> TestResult {
    let state = test_state()?;
    let opened = dispatch_browser_capability(
        &state,
        "browser.open",
        &json!({ "url": "https://example.test/control" }),
    )
    .await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("missing tab_id")?;

    let handover = dispatch_browser_capability(
        &state,
        "browser.control",
        &json!({ "tab_id": tab_id, "action": "request_control" }),
    )
    .await?;
    assert_eq!(handover["owner"].as_str(), Some("human"));

    let resumed = dispatch_browser_capability(
        &state,
        "browser.control",
        &json!({ "tab_id": tab_id, "action": "resume" }),
    )
    .await?;
    assert_eq!(resumed["owner"].as_str(), Some("agent"));
    Ok(())
}

#[tokio::test]
async fn privacy_operates_on_real_cookie_jar_and_tracking_stripper() -> TestResult {
    let state = test_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));
    let url = "https://example.test";
    let secret_cookie_value = "super-secret-cookie-val-123";

    let _ = dispatch_browser_capability(&state, "browser.open", &json!({ "url": url })).await?;
    let _ = dispatch_browser_capability(
        &state,
        "browser.cookies",
        &json!({
            "action": "set",
            "url": url,
            "name": "sid",
            "value": secret_cookie_value,
            "http_only": true,
            "same_site": "strict",
        }),
    )
    .await?;

    let listed = dispatch_browser_capability(
        &state,
        "browser.privacy",
        &json!({ "action": "list_cookies", "origin": url }),
    )
    .await?;
    assert_eq!(listed["total_count"].as_u64(), Some(1));
    assert!(!listed.to_string().contains(secret_cookie_value));

    let state_cookies = provider
        .read("state://browser/cookies")
        .ok_or("missing state://browser/cookies")?;
    assert_eq!(state_cookies.value["total_count"].as_u64(), Some(1));
    assert!(
        !state_cookies
            .value
            .to_string()
            .contains(secret_cookie_value)
    );

    let stripped = dispatch_browser_capability(
        &state,
        "browser.privacy",
        &json!({
            "action": "strip_tracking_url",
            "url": "https://example.test/page?fbclid=abc123&keep=yes",
        }),
    )
    .await?;
    assert_eq!(stripped["removed_count"].as_u64(), Some(1));
    assert_eq!(
        stripped["stripped_url"].as_str(),
        Some("https://example.test/page?keep=yes")
    );

    let cleared = dispatch_browser_capability(
        &state,
        "browser.privacy",
        &json!({
            "action": "clear_browsing_data",
            "origin": url,
            "clear_cookies": true,
            "clear_history": true,
        }),
    )
    .await?;
    assert_eq!(cleared["cookies_removed"].as_u64(), Some(1));
    assert_eq!(cleared["history_cleared"].as_bool(), Some(true));
    Ok(())
}

#[tokio::test]
async fn credentials_use_real_vault_and_never_leak_passwords() -> TestResult {
    let state = test_state()?;
    let origin = "https://auth.example.test";
    let password = "hunter2-ultra-secret-password";

    let saved = dispatch_browser_capability(
        &state,
        "browser.credentials",
        &json!({
            "action": "save_credential",
            "origin": origin,
            "id": "acct-1",
            "username": "alice@example.test",
            "password": password,
        }),
    )
    .await?;
    assert_eq!(saved["id"].as_str(), Some("acct-1"));
    assert!(!saved.to_string().contains(password));

    let listed = dispatch_browser_capability(
        &state,
        "browser.credentials",
        &json!({ "action": "list_accounts", "origin": origin }),
    )
    .await?;
    assert_eq!(listed["total_count"].as_u64(), Some(1));
    assert_eq!(listed["accounts"][0]["id"].as_str(), Some("acct-1"));
    assert!(!listed.to_string().contains(password));

    let export = dispatch_browser_capability(
        &state,
        "browser.credentials",
        &json!({ "action": "export_raw" }),
    )
    .await;
    assert!(export.is_err(), "export_raw must be denied for agents");
    Ok(())
}

#[tokio::test]
async fn lifecycle_returns_live_version_pid_and_counts() -> TestResult {
    let state = test_state()?;
    let _ = dispatch_browser_capability(
        &state,
        "browser.open",
        &json!({ "url": "https://example.test/life" }),
    )
    .await?;

    let info = dispatch_browser_capability(
        &state,
        "browser.lifecycle",
        &json!({ "action": "inspect_version" }),
    )
    .await?;
    assert_eq!(info["version"].as_str(), Some(env!("CARGO_PKG_VERSION")));
    assert_eq!(info["pid"].as_u64(), Some(u64::from(std::process::id())));
    assert_eq!(info["live_tab_count"].as_u64(), Some(1));
    assert_eq!(info["live_window_count"].as_u64(), Some(1));
    Ok(())
}
