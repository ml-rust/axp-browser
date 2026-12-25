//! Graphical parity tests for host subsystems, observation, and recovery:
//! `browser.frames`, `browser.devtools`, `browser.diagnostics`, `browser.extensions`,
//! `browser.lifecycle`, `browser.prompts`, `browser.sync`, `browser.ai`, `browser.recovery`.

use axp_browser_proto::{
    BROWSER_AI, BROWSER_DEVTOOLS, BROWSER_DIAGNOSTICS, BROWSER_EXTENSIONS, BROWSER_FRAMES,
    BROWSER_LIFECYCLE, BROWSER_OPEN, BROWSER_PROMPTS, BROWSER_RECOVERY, BROWSER_SYNC,
    ShellControlCommand,
};
use serde_json::json;

use super::{ParityHarness, TestResult};

#[tokio::test]
async fn frames_devtools_diagnostics_extensions_and_lifecycle_parity() -> TestResult {
    let h = ParityHarness::new()?;
    let opened = h
        .call(BROWSER_OPEN, json!({ "url": "https://example.test/sub" }))
        .await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("missing tab_id")?;

    // browser.frames list matches authoritative frame count
    let frames = h.call(BROWSER_FRAMES, json!({ "action": "list" })).await?;
    assert_eq!(frames["frames"].as_array().map(Vec::len), Some(1));
    let empty_frames = h
        .call(
            BROWSER_FRAMES,
            json!({ "action": "list", "tab_id": 999_999 }),
        )
        .await?;
    assert_eq!(empty_frames["frames"].as_array().map(Vec::len), Some(0));

    // browser.devtools snapshot + ShellControlCommand wire parity
    let dt = h
        .call(
            BROWSER_DEVTOOLS,
            json!({ "action": "snapshot", "tab_id": tab_id }),
        )
        .await?;
    assert!(dt.is_object());
    let dt_cmd =
        ParityHarness::roundtrip_shell_cmd(&ShellControlCommand::SetDevToolsOpen { open: true })?;
    assert_eq!(dt_cmd, ShellControlCommand::SetDevToolsOpen { open: true });

    // browser.diagnostics summary
    let diag = h
        .call(BROWSER_DIAGNOSTICS, json!({ "action": "summary" }))
        .await?;
    assert!(diag.is_object());
    assert!(
        h.call(BROWSER_DIAGNOSTICS, json!({ "action": "unknown_op" }))
            .await
            .is_err()
    );

    // browser.extensions list
    let exts = h
        .call(BROWSER_EXTENSIONS, json!({ "action": "list" }))
        .await?;
    assert!(exts["extensions"].is_array());
    assert!(
        h.call(BROWSER_EXTENSIONS, json!({ "action": "unknown_op" }))
            .await
            .is_err()
    );

    // browser.lifecycle inspect_version
    let lc = h
        .call(BROWSER_LIFECYCLE, json!({ "action": "inspect_version" }))
        .await?;
    assert!(lc.is_object());
    let _ = tab_id;
    assert!(
        h.call(BROWSER_LIFECYCLE, json!({ "action": "unknown_op" }))
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn prompts_sync_ai_and_recovery_parity_and_fail_closed() -> TestResult {
    let h = ParityHarness::new()?;

    // browser.prompts list + negative resolve missing id
    let prompts = h.call(BROWSER_PROMPTS, json!({ "action": "list" })).await?;
    assert_eq!(prompts["total_count"].as_u64(), Some(0));
    assert!(
        h.call(
            BROWSER_PROMPTS,
            json!({ "action": "resolve", "request_id": "missing", "allow": true }),
        )
        .await
        .is_err()
    );

    // browser.sync status (unconfigured fails closed on push)
    let sync_status = h.call(BROWSER_SYNC, json!({ "action": "status" })).await?;
    assert_eq!(sync_status["configured"].as_bool(), Some(false));
    assert!(
        h.call(BROWSER_SYNC, json!({ "action": "push" }))
            .await
            .is_err()
    );

    // browser.ai status + stage_approval + approve + negative disabled summarize
    let ai_status = h.call(BROWSER_AI, json!({ "action": "status" })).await?;
    assert_eq!(ai_status["enabled"].as_bool(), Some(false));
    assert!(
        h.call(
            BROWSER_AI,
            json!({
                "action": "summarize_text",
                "text": "must fail closed",
                "origin": "https://example.test",
                "title": "Test",
            }),
        )
        .await
        .is_err()
    );
    let staged = h
        .call(
            BROWSER_AI,
            json!({
                "action": "stage_approval",
                "summary": "Submit form",
                "requested_action": "click:#submit",
            }),
        )
        .await?;
    let approval_id = staged["approval_id"]
        .as_str()
        .ok_or("missing approval_id")?
        .to_owned();
    let approved = h
        .call(
            BROWSER_AI,
            json!({ "action": "approve", "approval_id": approval_id }),
        )
        .await?;
    assert_eq!(approved["status"].as_str(), Some("approved"));

    // browser.recovery list crashes + negative missing crash id
    let crashes = h
        .call(BROWSER_RECOVERY, json!({ "action": "list_crashes" }))
        .await?;
    assert!(crashes.is_object());
    assert!(
        h.call(
            BROWSER_RECOVERY,
            json!({ "action": "get_crash", "crash_id": "crash-missing" }),
        )
        .await
        .is_err()
    );
    Ok(())
}
