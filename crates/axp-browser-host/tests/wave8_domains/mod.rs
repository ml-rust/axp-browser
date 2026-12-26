//! Integration tests for the Wave 8 real-subsystem capabilities:
//! `browser.prompts`, `browser.sync`, `browser.ai`, and `browser.recovery`.

use std::sync::Arc;
use std::time::Duration;

use axp_browser_host::{
    ActorContext, BrowserServerOptions, BrowserServerState, BrowserStateProvider, ExecOptions,
    InProcessTestAdapter, PermissionRequestParams, PromptResolution, dispatch_browser_capability,
};
use axp_browser_proto::{
    BROWSER_AI, BROWSER_PROMPTS, BROWSER_RECOVERY, BROWSER_SYNC, CrashKind, CrashReport, HostEvent,
    PermissionDecision, PermissionKind,
};
use axp_core::StateProvider;
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn test_state() -> TestResult<Arc<BrowserServerState<InProcessTestAdapter>>> {
    Ok(Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions::insecure_for_tests(),
    )?))
}

#[tokio::test]
async fn ai_summarize_rejects_when_disabled_instead_of_fabricating() -> TestResult {
    let state = test_state()?;

    let status =
        dispatch_browser_capability(&state, BROWSER_AI, &json!({ "action": "status" })).await?;
    assert_eq!(status["enabled"], json!(false));
    assert_eq!(status["mode"], json!("disabled"));

    let err = dispatch_browser_capability(
        &state,
        BROWSER_AI,
        &json!({
            "action": "summarize_text",
            "text": "Important web document body that must not be faked.",
            "origin": "https://example.test",
            "title": "Example",
        }),
    )
    .await;
    assert!(
        err.is_err(),
        "browser.ai summarize_text must fail closed when AiMode::Disabled"
    );
    let msg = err.err().map(|e| e.to_string()).unwrap_or_default();
    assert!(
        msg.to_lowercase().contains("disabled"),
        "expected disabled error message, got: {msg}"
    );
    Ok(())
}

#[tokio::test]
async fn sync_uses_real_sync_engine_and_exposes_state_uri() -> TestResult {
    let state = test_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));

    let unconfigured =
        dispatch_browser_capability(&state, BROWSER_SYNC, &json!({ "action": "status" })).await?;
    assert_eq!(unconfigured["configured"], json!(false));
    assert_eq!(unconfigured["mode"], json!("unconfigured"));
    assert!(
        dispatch_browser_capability(&state, BROWSER_SYNC, &json!({ "action": "push" }))
            .await
            .is_err(),
        "push must fail when SyncEngine is not configured"
    );

    #[cfg(feature = "sync")]
    {
        let dir = std::env::temp_dir().join(format!(
            "axp-wave8-sync-{}-{}",
            std::process::id(),
            state.revision()
        ));
        let backend = axp_browser_sync::LocalDirBackend::new(&dir)?;
        let master_key = axp_browser_sync::MasterSyncKey::from_bytes([0x11u8; 32]);
        let mut engine = axp_browser_sync::SyncEngine::new(
            axp_browser_sync::SyncMode::Enabled,
            &master_key,
            "default",
            "device-a",
            backend,
        )?;
        engine.add_bookmark("https://example.test/synced", 1_700_000_000_000)?;
        state.subsystems().set_sync_engine(Some(engine))?;

        let status =
            dispatch_browser_capability(&state, BROWSER_SYNC, &json!({ "action": "status" }))
                .await?;
        assert_eq!(status["configured"], json!(true));
        assert_eq!(status["mode"], json!("enabled"));
        assert_eq!(status["profile_id"], json!("default"));
        assert_eq!(status["device_id"], json!("device-a"));

        let pushed =
            dispatch_browser_capability(&state, BROWSER_SYNC, &json!({ "action": "push" })).await?;
        assert_eq!(pushed["segment_seq"], json!(1));

        let pulled =
            dispatch_browser_capability(&state, BROWSER_SYNC, &json!({ "action": "pull" })).await?;
        assert_eq!(pulled["merged_segments"], json!(1));

        let entry = provider
            .read("state://browser/sync")
            .ok_or("missing state://browser/sync")?;
        assert_eq!(entry.value["configured"], json!(true));
        assert_eq!(entry.value["local_seq"], json!(1));

        let _ = std::fs::remove_dir_all(&dir);
    }
    Ok(())
}

#[tokio::test]
async fn prompts_coordinate_real_pending_requests_and_block_agent_allow() -> TestResult {
    let state = test_state()?;
    let empty =
        dispatch_browser_capability(&state, BROWSER_PROMPTS, &json!({ "action": "list" })).await?;
    assert_eq!(empty["total_count"], json!(0));

    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let coord = Arc::clone(state.permission_prompts());
    let req = PermissionRequestParams {
        tab_id: 7,
        profile_id: "default".to_owned(),
        top_site: "https://example.test".to_owned(),
        origin: "https://example.test".to_owned(),
        kind: PermissionKind::Notifications,
        is_agent_controlled: false,
    };

    let broker = axp_browser_host::SitePermissionBroker::in_memory()?;
    let waiter =
        tokio::spawn(async move { coord.request_permission(req, &broker, Some(&tx)).await });

    let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await?
        .ok_or("missing PermissionRequested event")?;
    let request_id = match event {
        HostEvent::PermissionRequested { request_id, .. } => request_id,
        other => return Err(format!("unexpected host event: {other:?}").into()),
    };

    let listed =
        dispatch_browser_capability(&state, BROWSER_PROMPTS, &json!({ "action": "list" })).await?;
    assert_eq!(listed["total_count"], json!(1));
    assert_eq!(listed["prompts"][0]["request_id"], json!(request_id));

    let agent_allow = dispatch_browser_capability(
        &state,
        BROWSER_PROMPTS,
        &json!({ "action": "allow", "request_id": request_id }),
    )
    .await;
    assert!(
        agent_allow.is_err(),
        "agent actor must not self-approve a human permission prompt"
    );

    let human_res = state.commands().respond_permission_prompt(
        &ActorContext::Human,
        &request_id,
        PromptResolution::AllowOnce,
        &ExecOptions::default(),
    )?;
    assert!(human_res.resolved);
    assert!(!human_res.persisted);

    let decision = waiter.await??;
    assert_eq!(decision, PermissionDecision::Allow);
    Ok(())
}

#[tokio::test]
async fn recovery_reads_real_crashes_receipts_and_state_uri() -> TestResult {
    let state = test_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));

    let report = CrashReport {
        report_id: "crash-wave8-1".to_owned(),
        timestamp_ms: 1_700_000_000_123,
        kind: CrashKind::RendererTaskPanic,
        app_version: "0.1.0".to_owned(),
        message: "simulated panic for recovery test".to_owned(),
        renderer_slot: Some(3),
        sanitized_url: Some("https://example.test/boom".to_owned()),
    };
    assert!(state.crash_store().write(&report)?);
    state.receipts().begin_dispatch("op-wave8-1", 1)?;

    let crashes = dispatch_browser_capability(
        &state,
        BROWSER_RECOVERY,
        &json!({ "action": "list_crashes" }),
    )
    .await?;
    assert_eq!(crashes["total_count"], json!(1));
    assert_eq!(crashes["crashes"][0]["report_id"], json!("crash-wave8-1"));

    let receipts = dispatch_browser_capability(
        &state,
        BROWSER_RECOVERY,
        &json!({ "action": "inspect_receipts" }),
    )
    .await?;
    assert_eq!(receipts["total_count"], json!(1));
    assert_eq!(receipts["receipts"][0]["op_id"], json!("op-wave8-1"));

    let entry = provider
        .read("state://browser/recovery")
        .ok_or("missing state://browser/recovery")?;
    assert_eq!(entry.value["crash_count"], json!(1));
    assert_eq!(entry.value["receipts"]["total_count"], json!(1));

    let cleared = dispatch_browser_capability(
        &state,
        BROWSER_RECOVERY,
        &json!({ "action": "clear_crashes" }),
    )
    .await?;
    assert_eq!(cleared["cleared_count"], json!(1));

    let after = dispatch_browser_capability(
        &state,
        BROWSER_RECOVERY,
        &json!({ "action": "list_crashes" }),
    )
    .await?;
    assert_eq!(after["total_count"], json!(0));
    Ok(())
}

#[tokio::test]
async fn ai_approval_stage_approve_reject_and_stale_reuse() -> TestResult {
    let state = test_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));

    let preview = dispatch_browser_capability(
        &state,
        BROWSER_AI,
        &json!({
            "action": "stage_approval",
            "summary": "Dry run entry",
            "requested_action": "noop",
            "dry_run": true,
        }),
    )
    .await?;
    assert_eq!(preview["status"], json!("pending"));
    let empty_state = provider
        .read("state://browser/ai")
        .ok_or("missing state://browser/ai")?;
    assert_eq!(empty_state.value["approval_queue"], json!([]));

    let staged_approve = dispatch_browser_capability(
        &state,
        BROWSER_AI,
        &json!({
            "action": "stage_approval",
            "summary": "Submit purchase order",
            "requested_action": "click:#buy",
        }),
    )
    .await?;
    let approve_id = staged_approve["approval_id"]
        .as_str()
        .ok_or("missing approval_id")?
        .to_owned();
    assert_eq!(staged_approve["status"], json!("pending"));
    assert_eq!(staged_approve["summary"], json!("Submit purchase order"));
    assert_eq!(staged_approve["requested_action"], json!("click:#buy"));

    let staged_reject = dispatch_browser_capability(
        &state,
        BROWSER_AI,
        &json!({
            "action": "stage_approval",
            "summary": "Delete account",
            "requested_action": "click:#delete",
        }),
    )
    .await?;
    let reject_id = staged_reject["approval_id"]
        .as_str()
        .ok_or("missing approval_id")?
        .to_owned();
    assert_ne!(approve_id, reject_id);

    let ai_state = provider
        .read("state://browser/ai")
        .ok_or("missing state://browser/ai")?;
    let queue = ai_state.value["approval_queue"]
        .as_array()
        .ok_or("approval_queue not an array")?;
    assert_eq!(queue.len(), 2);
    assert_eq!(queue[0]["approval_id"], json!(approve_id));
    assert_eq!(queue[0]["status"], json!("pending"));
    assert_eq!(queue[1]["approval_id"], json!(reject_id));
    assert_eq!(queue[1]["status"], json!("pending"));

    let approved = dispatch_browser_capability(
        &state,
        BROWSER_AI,
        &json!({ "action": "approve", "approval_id": approve_id }),
    )
    .await?;
    assert_eq!(approved["status"], json!("approved"));
    assert!(approved["resolved_at_millis"].is_u64());

    let stale_reject = dispatch_browser_capability(
        &state,
        BROWSER_AI,
        &json!({ "action": "reject", "approval_id": approve_id }),
    )
    .await;
    assert!(
        stale_reject.is_err(),
        "rejecting an already-approved approval_id must fail"
    );

    let final_state = provider
        .read("state://browser/ai")
        .ok_or("missing state://browser/ai")?;
    let final_queue = final_state.value["approval_queue"]
        .as_array()
        .ok_or("approval_queue not an array")?;
    assert_eq!(final_queue[0]["status"], json!("approved"));
    assert_eq!(final_queue[1]["status"], json!("pending"));
    Ok(())
}

#[tokio::test]
async fn ai_approval_reject_and_unknown_id_fail_closed() -> TestResult {
    let state = test_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));
    let staged = dispatch_browser_capability(
        &state,
        BROWSER_AI,
        &json!({
            "action": "stage_approval",
            "summary": "Delete account",
            "requested_action": "click:#delete",
        }),
    )
    .await?;
    let reject_id = staged["approval_id"]
        .as_str()
        .ok_or("missing approval_id")?
        .to_owned();

    let rejected = dispatch_browser_capability(
        &state,
        BROWSER_AI,
        &json!({ "action": "reject", "approval_id": reject_id }),
    )
    .await?;
    assert_eq!(rejected["status"], json!("rejected"));
    assert!(rejected["resolved_at_millis"].is_u64());

    let stale_approve = dispatch_browser_capability(
        &state,
        BROWSER_AI,
        &json!({ "action": "approve", "approval_id": reject_id }),
    )
    .await;
    assert!(
        stale_approve.is_err(),
        "approving an already-rejected approval_id must fail"
    );

    let missing = dispatch_browser_capability(
        &state,
        BROWSER_AI,
        &json!({ "action": "approve", "approval_id": "apr_missing" }),
    )
    .await;
    assert!(missing.is_err(), "unknown approval_id must fail");

    let final_state = provider
        .read("state://browser/ai")
        .ok_or("missing state://browser/ai")?;
    let final_queue = final_state.value["approval_queue"]
        .as_array()
        .ok_or("approval_queue not an array")?;
    assert_eq!(final_queue[0]["status"], json!("rejected"));
    Ok(())
}

#[tokio::test]
async fn ai_clear_approvals_and_clear_crashes_noop_keep_revision_unchanged() -> TestResult {
    let state = test_state()?;
    let opts = ExecOptions::default();
    let actor = ActorContext::Agent { session_id: 1 };
    let before = state.revision();

    let cleared_ai = state.commands().ai_clear_approvals(&actor, &opts)?;
    assert_eq!(cleared_ai["cleared_count"], json!(0));
    assert_eq!(cleared_ai["revision"], json!(before));
    assert_eq!(state.revision(), before);

    let cleared_crashes = state.commands().clear_crashes(&actor, &opts)?;
    assert_eq!(cleared_crashes.cleared_count, 0);
    assert_eq!(cleared_crashes.revision, before);
    assert_eq!(state.revision(), before);
    Ok(())
}
