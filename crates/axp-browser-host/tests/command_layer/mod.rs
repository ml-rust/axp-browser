//! Integration tests for the shared authoritative `BrowserCommandService` layer.

use std::sync::Arc;

use axp_browser_host::{
    ActorContext, BrowserServerOptions, BrowserServerState, BrowserStateProvider, ExecOptions,
    InProcessTestAdapter, dispatch_browser_capability,
};
use axp_core::StateProvider;
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn make_state() -> TestResult<Arc<BrowserServerState<InProcessTestAdapter>>> {
    Ok(Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions::insecure_for_tests(),
    )?))
}

fn tabs_array(tabs_entry: &Value) -> TestResult<&[Value]> {
    tabs_entry["tabs"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "state://browser/tabs missing `tabs` array".into())
}

fn ui_contains_tab(ui_value: &Value, tab_id: u64) -> bool {
    ui_value["layout"]["tab_rects"]
        .as_array()
        .is_some_and(|rects| rects.iter().any(|item| item[0].as_u64() == Some(tab_id)))
}

#[tokio::test]
async fn unified_tab_creation_human_and_axp_share_single_authority() -> TestResult {
    let state = make_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));
    let url = "https://example.test/shared-authority";

    let created = state
        .commands()
        .create_tab(&ActorContext::Human, 1, None, url, &ExecOptions::default())
        .await?;
    assert_eq!(created.url, url);
    assert!(!created.dry_run);

    let tabs_entry = provider
        .read("state://browser/tabs")
        .ok_or("missing state://browser/tabs after create_tab")?;
    let tabs = tabs_array(&tabs_entry.value)?;
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0]["tab_id"].as_u64(), Some(created.tab_id));
    assert_eq!(tabs[0]["url"].as_str(), Some(url));

    let ui_entry = provider
        .read("state://browser/ui")
        .ok_or("missing state://browser/ui after create_tab")?;
    assert!(
        ui_contains_tab(&ui_entry.value, created.tab_id),
        "state://browser/ui did not contain human-created tab {}: {}",
        created.tab_id,
        ui_entry.value
    );

    let _closed = dispatch_browser_capability(
        &state,
        "browser.close",
        &json!({ "tab_id": created.tab_id }),
    )
    .await?;

    let tabs_after = provider
        .read("state://browser/tabs")
        .ok_or("missing state://browser/tabs after browser.close")?;
    assert!(tabs_array(&tabs_after.value)?.is_empty());

    let ui_after = provider
        .read("state://browser/ui")
        .ok_or("missing state://browser/ui after browser.close")?;
    assert!(
        !ui_contains_tab(&ui_after.value, created.tab_id),
        "state://browser/ui retained closed tab {}: {}",
        created.tab_id,
        ui_after.value
    );
    Ok(())
}

#[tokio::test]
async fn dry_run_create_tab_has_zero_side_effects_and_does_not_reserve_idempotency_key()
-> TestResult {
    let state = make_state()?;
    let rev_before = state.revision();
    let dry_opts = ExecOptions {
        dry_run: true,
        expected_revision: None,
        idempotency_key: Some("k1".to_owned()),
    };

    let dry = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 1 },
            1,
            None,
            "https://example.test/dry-run",
            &dry_opts,
        )
        .await?;
    assert!(dry.dry_run);
    assert_eq!(state.revision(), rev_before);
    assert!(state.commands().list_tabs(None).await.is_empty());

    let real_opts = ExecOptions {
        dry_run: false,
        expected_revision: None,
        idempotency_key: Some("k1".to_owned()),
    };
    let real = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 1 },
            1,
            None,
            "https://example.test/dry-run",
            &real_opts,
        )
        .await?;
    assert!(!real.dry_run);
    assert!(state.revision() > rev_before);
    let tabs = state.commands().list_tabs(None).await;
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].tab_id, real.tab_id);
    Ok(())
}

#[tokio::test]
async fn idempotency_key_replays_matching_and_rejects_divergent() -> TestResult {
    let state = make_state()?;
    let opts = ExecOptions {
        dry_run: false,
        expected_revision: None,
        idempotency_key: Some("idem-create-1".to_owned()),
    };

    let first = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 7 },
            1,
            None,
            "https://example.test/idem-a",
            &opts,
        )
        .await?;
    let replay = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 7 },
            1,
            None,
            "https://example.test/idem-a",
            &opts,
        )
        .await?;
    assert_eq!(replay.tab_id, first.tab_id);
    assert_eq!(state.commands().list_tabs(None).await.len(), 1);

    let divergent = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 7 },
            1,
            None,
            "https://example.test/idem-b",
            &opts,
        )
        .await;
    assert!(
        divergent.is_err(),
        "reusing idempotency key with divergent URL must fail"
    );
    assert_eq!(state.commands().list_tabs(None).await.len(), 1);
    Ok(())
}

#[tokio::test]
async fn expected_revision_mismatch_returns_revision_conflict() -> TestResult {
    let state = make_state()?;
    let initial = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "https://example.test/rev-seed",
            &ExecOptions::default(),
        )
        .await?;
    let stale_rev = initial.revision.saturating_sub(1);
    let opts = ExecOptions {
        dry_run: false,
        expected_revision: Some(stale_rev),
        idempotency_key: None,
    };

    let err = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "https://example.test/rev-stale",
            &opts,
        )
        .await;
    assert!(err.is_err(), "stale expected_revision must fail");
    assert_eq!(state.commands().list_tabs(None).await.len(), 1);
    Ok(())
}

#[tokio::test]
async fn navigation_back_forward_per_tab_isolation() -> TestResult {
    let state = make_state()?;
    let cmds = state.commands();

    let t1 = cmds
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "https://example.test/t1-a",
            &ExecOptions::default(),
        )
        .await?;
    let t2 = cmds
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "https://example.test/t2-a",
            &ExecOptions::default(),
        )
        .await?;

    let t1_back_err = cmds
        .go_back(&ActorContext::Human, t1.tab_id, &ExecOptions::default())
        .await;
    assert!(
        t1_back_err.is_err(),
        "go_back at start of history must fail cleanly"
    );

    let _t1_b = cmds
        .navigate(
            &ActorContext::Human,
            t1.tab_id,
            "https://example.test/t1-b",
            &ExecOptions::default(),
        )
        .await?;
    let _t2_b = cmds
        .navigate(
            &ActorContext::Human,
            t2.tab_id,
            "https://example.test/t2-b",
            &ExecOptions::default(),
        )
        .await?;

    let t1_back = cmds
        .go_back(&ActorContext::Human, t1.tab_id, &ExecOptions::default())
        .await?;
    assert_eq!(t1_back.url, "https://example.test/t1-a");
    assert!(t1_back.can_go_forward);

    let tabs_mid = cmds.list_tabs(None).await;
    let t2_mid = tabs_mid
        .iter()
        .find(|t| t.tab_id == t2.tab_id)
        .ok_or("missing tab 2 after tab 1 go_back")?;
    assert_eq!(t2_mid.url, "https://example.test/t2-b");

    let t1_fwd = cmds
        .go_forward(&ActorContext::Human, t1.tab_id, &ExecOptions::default())
        .await?;
    assert_eq!(t1_fwd.url, "https://example.test/t1-b");
    assert!(t1_fwd.can_go_back);
    Ok(())
}

#[tokio::test]
async fn ui_snapshot_reflects_live_tabs_and_measured_viewport() -> TestResult {
    let state = make_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));
    state.set_measured_viewport(800, 600, true);

    let url = "https://example.test/measured-live-tab";
    let tab = state
        .commands()
        .create_tab(&ActorContext::Human, 1, None, url, &ExecOptions::default())
        .await?;

    let ui_entry = provider
        .read("state://browser/ui")
        .ok_or("missing state://browser/ui")?;
    let data = &ui_entry.value;

    assert_eq!(data["layout"]["window_w"].as_u64(), Some(800));
    assert_eq!(data["layout"]["window_h"].as_u64(), Some(600));
    assert!(
        ui_contains_tab(data, tab.tab_id),
        "expected tab {} in layout.tab_rects: {}",
        tab.tab_id,
        data
    );

    let serialized = data.to_string();
    assert!(
        serialized.contains(url),
        "state://browser/ui missing live tab URL `{url}`: {serialized}"
    );
    let synthetic_title = format!("\"title\":\"Tab {}\"", tab.tab_id);
    assert!(
        !serialized.contains(&synthetic_title),
        "state://browser/ui still contains synthetic title {synthetic_title}"
    );
    Ok(())
}

#[test]
fn unaffected_domain_state_uri_stays_invariant_across_bookmark_mutation() -> TestResult {
    let state = make_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));

    let bookmarks_before = provider
        .read("state://browser/bookmarks")
        .ok_or("missing state://browser/bookmarks before")?;
    let settings_before = provider
        .read("state://browser/settings")
        .ok_or("missing state://browser/settings before")?;
    let settings_json_before = serde_json::to_vec(&settings_before.value)?;

    let _bookmark = state.commands().add_bookmark(
        &ActorContext::Human,
        "https://example.test/isolation",
        Some("Isolation Check"),
        None,
        &ExecOptions::default(),
    )?;

    let bookmarks_after = provider
        .read("state://browser/bookmarks")
        .ok_or("missing state://browser/bookmarks after")?;
    let settings_after = provider
        .read("state://browser/settings")
        .ok_or("missing state://browser/settings after")?;
    let settings_json_after = serde_json::to_vec(&settings_after.value)?;

    assert!(
        bookmarks_after.revision > bookmarks_before.revision,
        "expected state://browser/bookmarks rev to advance: before={} after={}",
        bookmarks_before.revision,
        bookmarks_after.revision
    );
    assert_eq!(settings_after.revision, settings_before.revision);
    assert_eq!(settings_json_after, settings_json_before);
    Ok(())
}

#[tokio::test]
async fn browsr_internal_urls_create_navigate_and_skip_history() -> TestResult {
    let state = make_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));

    let created = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "browsr://welcome",
            &ExecOptions::default(),
        )
        .await?;
    assert_eq!(created.url, "browsr://welcome");

    let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let navigated = state
        .commands()
        .navigate_cancellable(
            &ActorContext::Human,
            created.tab_id,
            "browsr://settings",
            false,
            &ExecOptions::default(),
            cancel_rx,
        )
        .await?
        .ok_or("expected navigation result for browsr://settings")?;
    assert_eq!(navigated.url, "browsr://settings");

    let tab = state.get_tab(created.tab_id).await?;
    assert_eq!(tab.url, "browsr://settings");

    let history = provider
        .read("state://browser/history")
        .ok_or("missing state://browser/history")?;
    assert!(
        history.value["entries"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "browsr:// visits must not be recorded in history: {}",
        history.value
    );
    Ok(())
}

#[tokio::test]
async fn disallowed_navigation_schemes_remain_rejected() -> TestResult {
    let state = make_state()?;
    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "browsr://welcome",
            &ExecOptions::default(),
        )
        .await?;

    for bad_url in ["file:///etc/passwd", "javascript:alert(1)"] {
        let create_err = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                1,
                None,
                bad_url,
                &ExecOptions::default(),
            )
            .await
            .expect_err("expected disallowed scheme to be rejected in create_tab");
        assert!(
            create_err
                .to_string()
                .contains("unsupported navigation scheme"),
            "unexpected error for create_tab({bad_url}): {create_err}"
        );

        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let nav_err = state
            .commands()
            .navigate_cancellable(
                &ActorContext::Human,
                tab.tab_id,
                bad_url,
                false,
                &ExecOptions::default(),
                cancel_rx,
            )
            .await
            .expect_err("expected disallowed scheme to be rejected in navigate");
        assert!(
            nav_err
                .to_string()
                .contains("unsupported navigation scheme"),
            "unexpected error for navigate({bad_url}): {nav_err}"
        );
    }
    Ok(())
}
