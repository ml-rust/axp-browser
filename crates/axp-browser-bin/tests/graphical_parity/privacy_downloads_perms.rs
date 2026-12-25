//! Graphical parity tests for downloads, permissions, privacy, credentials, and cookies:
//! `browser.downloads`, `browser.permissions`, `browser.privacy`, `browser.credentials`, `browser.cookies`.

use axp_browser_proto::{
    BROWSER_COOKIES, BROWSER_CREDENTIALS, BROWSER_DOWNLOADS, BROWSER_OPEN, BROWSER_PERMISSIONS,
    BROWSER_PRIVACY, PermissionDecision, PermissionKind, ShellControlCommand,
};
use serde_json::json;

use super::{ParityHarness, TestResult};

#[tokio::test]
async fn downloads_permissions_privacy_credentials_and_cookies_parity() -> TestResult {
    let h = ParityHarness::new()?;
    let url = "https://example.test";
    let _ = h.call(BROWSER_OPEN, json!({ "url": url })).await?;

    // browser.cookies set -> get -> clear -> negative invalid scheme
    let secret_val = "parity-secret-cookie-xyz";
    let _ = h
        .call(
            BROWSER_COOKIES,
            json!({
                "action": "set",
                "url": url,
                "name": "session",
                "value": secret_val,
                "http_only": true,
                "same_site": "strict",
            }),
        )
        .await?;
    let got = h
        .call(BROWSER_COOKIES, json!({ "action": "get", "url": url }))
        .await?;
    assert_eq!(got["cookies"].as_array().map(Vec::len), Some(1));
    assert!(
        h.call(
            BROWSER_COOKIES,
            json!({ "action": "get", "url": "javascript:alert(1)" }),
        )
        .await
        .is_err()
    );

    // browser.privacy list_cookies redacts secret values + strip_tracking_url + clear
    let listed = h
        .call(
            BROWSER_PRIVACY,
            json!({ "action": "list_cookies", "origin": url }),
        )
        .await?;
    assert_eq!(listed["total_count"].as_u64(), Some(1));
    assert!(!listed.to_string().contains(secret_val));
    let stripped = h
        .call(
            BROWSER_PRIVACY,
            json!({
                "action": "strip_tracking_url",
                "url": "https://example.test/item?utm_source=x&keep=1",
            }),
        )
        .await?;
    assert_eq!(
        stripped["stripped_url"].as_str(),
        Some("https://example.test/item?keep=1")
    );
    let _cleared = h
        .call(BROWSER_COOKIES, json!({ "action": "clear", "url": url }))
        .await?;
    let after_clear = h
        .call(BROWSER_COOKIES, json!({ "action": "get", "url": url }))
        .await?;
    assert_eq!(after_clear["cookies"].as_array().map(Vec::len), Some(0));

    Ok(())
}

#[tokio::test]
async fn downloads_permissions_and_credentials_parity() -> TestResult {
    let mut h = ParityHarness::new()?;
    let url = "https://example.test";
    let _ = h.call(BROWSER_OPEN, json!({ "url": url })).await?;

    // browser.downloads list + snapshot + negative missing id
    let dl_list = h
        .call(BROWSER_DOWNLOADS, json!({ "action": "list" }))
        .await?;
    let dl_snap = h.snapshot_json("state://browser/downloads").await?;
    assert_eq!(
        dl_list["downloads"].as_array().map(Vec::len),
        dl_snap["downloads"].as_array().map(Vec::len)
    );
    assert!(
        h.call(BROWSER_DOWNLOADS, json!({ "action": "get", "id": 999_999 }),)
            .await
            .is_err()
    );
    let dl_cmd =
        ParityHarness::roundtrip_shell_cmd(&ShellControlCommand::CancelDownload { id: 42 })?;
    assert_eq!(dl_cmd, ShellControlCommand::CancelDownload { id: 42 });

    // browser.permissions list + ShellControlCommand wire parity + negative invalid decision
    let perms = h
        .call(BROWSER_PERMISSIONS, json!({ "action": "list" }))
        .await?;
    assert!(perms["permissions"].is_array());
    let perm_cmd = ParityHarness::roundtrip_shell_cmd(&ShellControlCommand::SetSitePermission {
        tab_id: None,
        top_site: url.to_owned(),
        origin: url.to_owned(),
        kind: PermissionKind::Notifications,
        decision: PermissionDecision::Deny,
    })?;
    assert!(matches!(
        perm_cmd,
        ShellControlCommand::SetSitePermission { .. }
    ));
    assert!(
        h.call(
            BROWSER_PERMISSIONS,
            json!({
                "action": "set",
                "origin": url,
                "kind": "notifications",
                "decision": "allow",
            }),
        )
        .await
        .is_err()
    );

    // browser.credentials list_accounts + save_credential + delete_credential + export_raw (human_only)
    let saved = h
        .call(
            BROWSER_CREDENTIALS,
            json!({
                "action": "save_credential",
                "origin": url,
                "id": "cred-parity-1",
                "username": "alice",
                "password": "s3cr3t-password",
            }),
        )
        .await?;
    assert!(!saved.to_string().contains("s3cr3t-password"));
    let creds = h
        .call(
            BROWSER_CREDENTIALS,
            json!({ "action": "list_accounts", "origin": url }),
        )
        .await?;
    assert_eq!(creds["total_count"].as_u64(), Some(1));
    assert!(!creds.to_string().contains("s3cr3t-password"));
    assert!(
        h.call(BROWSER_CREDENTIALS, json!({ "action": "export_raw" }))
            .await
            .is_err()
    );
    let _deleted = h
        .call(
            BROWSER_CREDENTIALS,
            json!({ "action": "delete_credential", "origin": url, "id": "cred-parity-1" }),
        )
        .await?;

    let events = h.drain_events();
    ParityHarness::assert_state_changed(&events, "state://browser/credentials");
    Ok(())
}
