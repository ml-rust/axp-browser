//! Integration tests for Wave 4b Priority 1 browser domains and restored state URIs.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axp_browser_host::{
    ActorContext, BrowserServerOptions, BrowserServerState, BrowserStateProvider, ExecOptions,
    InProcessTestAdapter, ProfileRegistry,
};
use axp_browser_proto::DownloadState;
use axp_core::StateProvider;
use ring::digest::{SHA256, digest};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DOWNLOAD_PAYLOAD: &[u8] = b"REAL-DOWNLOAD-PAYLOAD-12345";

fn make_state() -> TestResult<Arc<BrowserServerState<InProcessTestAdapter>>> {
    Ok(Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions::insecure_for_tests(),
    )?))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let d = digest(&SHA256, bytes);
    let mut out = String::with_capacity(d.as_ref().len() * 2);
    for b in d.as_ref() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn unique_temp_dir(prefix: &str) -> TestResult<PathBuf> {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[tokio::test]
async fn windows_create_focus_resize_and_close_closes_live_tabs() -> TestResult {
    let state = make_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));
    let opts = ExecOptions::default();
    let human = ActorContext::Human;

    let win2 = state
        .commands()
        .create_window(&human, Some("Second"), Some(900), Some(700), &opts)
        .await?;
    assert_eq!(win2.window_id, 2);

    let tab2 = state
        .commands()
        .create_tab(
            &human,
            win2.window_id,
            None,
            "https://example.test/win2",
            &opts,
        )
        .await?;

    let focused = state
        .commands()
        .focus_window(&human, win2.window_id, &opts)
        .await?;
    assert!(focused.focused);

    let _resized = state
        .commands()
        .resize_window(&human, win2.window_id, 1024, 640, &opts)
        .await?;
    let ui = provider
        .read("state://browser/ui")
        .ok_or("missing state://browser/ui after resize_window")?;
    assert_eq!(ui.value["viewport"]["width"].as_u64(), Some(1024));
    assert_eq!(ui.value["viewport"]["height"].as_u64(), Some(640));

    let closed = state
        .commands()
        .close_window(&human, win2.window_id, &opts)
        .await?;
    assert!(closed.closed);
    assert!(closed.closed_tab_ids.contains(&tab2.tab_id));
    assert!(state.get_snapshot(tab2.tab_id).is_none());
    assert!(
        state
            .commands()
            .list_tabs(None)
            .await
            .into_iter()
            .filter(|t| t.window_id == win2.window_id)
            .count()
            == 0
    );
    Ok(())
}

#[tokio::test]
async fn tabs_duplicate_reopen_pin_and_mute_operate_live_tabs() -> TestResult {
    let state = make_state()?;
    let opts = ExecOptions::default();
    let human = ActorContext::Human;
    let url = "https://example.test/tab-ext";

    let orig = state
        .commands()
        .create_tab(&human, 1, None, url, &opts)
        .await?;
    let dup = state
        .commands()
        .duplicate_tab(&human, orig.tab_id, &opts)
        .await?;
    assert_ne!(dup.tab_id, orig.tab_id);
    assert_eq!(dup.url, url);

    let pinned = state
        .commands()
        .set_tab_pinned(&human, dup.tab_id, true, &opts)
        .await?;
    assert!(pinned.pinned);

    let muted = state
        .commands()
        .set_tab_muted(&human, dup.tab_id, true, &opts)
        .await?;
    assert!(muted.muted);

    let closed = state
        .commands()
        .close_tab(&human, dup.tab_id, &opts)
        .await?;
    assert!(closed.closed);
    assert!(state.get_snapshot(dup.tab_id).is_none());

    let reopened = state.commands().reopen_closed_tab(&human, &opts).await?;
    assert_ne!(reopened.tab_id, dup.tab_id);
    assert_eq!(reopened.url, url);
    assert!(state.get_snapshot(reopened.tab_id).is_some());
    Ok(())
}

#[tokio::test]
async fn bookmarks_and_automatic_navigation_history_work_and_clear() -> TestResult {
    let state = make_state()?;
    let opts = ExecOptions::default();
    let human = ActorContext::Human;
    let bm_url = "https://example.test/bookmark";
    let nav_url = "https://example.test/visited";

    let added = state
        .commands()
        .add_bookmark(&human, bm_url, Some("Example"), None, &opts)?;
    let listed = state.commands().list_bookmarks(None)?;
    assert!(listed.iter().any(|b| b.id == added.id && b.url == bm_url));

    let removed = state.commands().remove_bookmark(&human, &added.id, &opts)?;
    assert!(removed.removed);
    assert!(state.commands().list_bookmarks(None)?.is_empty());

    let tab = state
        .commands()
        .create_tab(&human, 1, None, "https://example.test/start", &opts)
        .await?;
    let _nav = state
        .commands()
        .navigate(&human, tab.tab_id, nav_url, &opts)
        .await?;
    let history = state.commands().list_history(None, None)?;
    assert!(
        history.iter().any(|h| h.url == nav_url),
        "navigation did not automatically record {nav_url} in history: {history:?}"
    );

    let cleared = state.commands().clear_history(&human, &opts)?;
    assert!(cleared.cleared);
    assert!(state.commands().list_history(None, None)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn settings_apply_live_to_ui_and_reject_invalid_values() -> TestResult {
    let state = make_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));
    let opts = ExecOptions::default();
    let human = ActorContext::Human;

    let _updated = state
        .commands()
        .set_setting(&human, "theme_dark", json!(true), &opts)?;
    let settings_entry = provider
        .read("state://browser/settings")
        .ok_or("missing state://browser/settings")?;
    assert_eq!(settings_entry.value["theme_dark"].as_bool(), Some(true));

    let ui_entry = provider
        .read("state://browser/ui")
        .ok_or("missing state://browser/ui")?;
    assert_eq!(ui_entry.value["state"]["theme_dark"].as_bool(), Some(true));

    let err = state
        .commands()
        .set_setting(&human, "default_zoom", json!(999), &opts);
    assert!(
        err.is_err(),
        "expected invalid default_zoom=999 to be rejected"
    );
    Ok(())
}

#[tokio::test]
async fn settings_noop_writes_and_reset_keep_revision_unchanged() -> TestResult {
    let state = make_state()?;
    let opts = ExecOptions::default();
    let human = ActorContext::Human;

    let initial = state.commands().get_settings()?;
    let base_rev = initial.revision;

    // Setting download_dir to its already-current value (None) is a no-op.
    let noop_dir = state
        .commands()
        .set_setting(&human, "download_dir", json!(null), &opts)?;
    assert_eq!(noop_dir.revision, base_rev);
    assert_eq!(state.commands().get_settings()?.revision, base_rev);

    // Resetting when already at defaults is a no-op.
    let noop_reset = state.commands().reset_settings(&human, &opts)?;
    assert_eq!(noop_reset.revision, base_rev);

    // Changing to a new value bumps revision by 1.
    let updated = state
        .commands()
        .set_setting(&human, "default_zoom", json!(110), &opts)?;
    assert_eq!(updated.revision, base_rev + 1);
    assert_eq!(state.commands().get_settings()?.revision, base_rev + 1);

    // Setting the same new value again keeps revision unchanged.
    let repeat = state
        .commands()
        .set_setting(&human, "default_zoom", json!(110), &opts)?;
    assert_eq!(repeat.revision, base_rev + 1);
    assert_eq!(state.commands().get_settings()?.revision, base_rev + 1);

    Ok(())
}

#[tokio::test]
async fn permissions_block_agent_self_approval_and_allow_human_grant() -> TestResult {
    let state = make_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));
    let opts = ExecOptions::default();
    let origin = "https://example.test";

    let agent_err = state.commands().set_permission(
        &ActorContext::Agent { session_id: 1 },
        origin,
        "geolocation",
        "allow",
        &opts,
    );
    assert!(
        agent_err.is_err(),
        "agent actor must not self-approve geolocation permission"
    );

    let granted = state.commands().set_permission(
        &ActorContext::Human,
        origin,
        "geolocation",
        "allow",
        &opts,
    )?;
    assert_eq!(granted.decision, "allow");

    let fetched = state.commands().get_permission(origin, "geolocation")?;
    assert_eq!(fetched.decision, "allow");

    let perms_entry = provider
        .read("state://browser/permissions")
        .ok_or("missing state://browser/permissions")?;
    let serialized = perms_entry.value.to_string();
    assert!(
        serialized.contains("geolocation") && serialized.contains("allow"),
        "state://browser/permissions missing granted entry: {serialized}"
    );
    Ok(())
}

#[tokio::test]
async fn profiles_create_and_list_use_real_registry() -> TestResult {
    let dir = unique_temp_dir("axp-profiles-test")?;
    let registry = Arc::new(ProfileRegistry::with_data_dir(dir.clone(), "default")?);
    let state = Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions {
            profile_registry: Some(registry),
            ..BrowserServerOptions::insecure_for_tests()
        },
    )?);

    let created =
        state
            .commands()
            .create_profile(&ActorContext::Human, "work", &ExecOptions::default())?;
    assert_eq!(created.profile_id, "work");

    let profiles = state.commands().list_profiles().await;
    let ids: Vec<&str> = profiles.iter().map(|p| p.profile_id.as_str()).collect();
    assert!(
        ids.contains(&"default") && ids.contains(&"work"),
        "expected default and work profiles, got: {ids:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_transfer_real_http_bytes_and_verify_sha256() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut req_buf = [0u8; 1024];
        let _ = stream.read(&mut req_buf).await;
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
            DOWNLOAD_PAYLOAD.len()
        );
        let _ = stream.write_all(header.as_bytes()).await;
        let _ = stream.write_all(DOWNLOAD_PAYLOAD).await;
        let _ = stream.shutdown().await;
    });

    let dir = unique_temp_dir("axp-downloads-test")?;
    let state = Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions {
            transfer_root: Some(dir.clone()),
            allow_loopback_downloads: true,
            ..BrowserServerOptions::default()
        },
    )?);
    let url = format!("http://{addr}/payload.bin");
    let human = ActorContext::Human;

    let dry = state
        .commands()
        .start_download(
            &human,
            &url,
            Some("payload.bin"),
            &ExecOptions {
                dry_run: true,
                ..ExecOptions::default()
            },
        )
        .await?;
    assert_eq!(dry.bytes_received, 0);
    assert!(state.commands().list_downloads().await.is_empty());

    let started = state
        .commands()
        .start_download(&human, &url, Some("payload.bin"), &ExecOptions::default())
        .await?;
    let mut final_dl = started.clone();
    for _ in 0..100 {
        final_dl = state.commands().get_download(started.id).await?;
        if matches!(
            final_dl.state,
            DownloadState::Completed | DownloadState::Failed { .. } | DownloadState::Canceled
        ) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert_eq!(final_dl.state, DownloadState::Completed);
    let disk_bytes = std::fs::read(&final_dl.dest_path)?;
    assert_eq!(disk_bytes, DOWNLOAD_PAYLOAD);
    assert_eq!(
        final_dl.sha256_hex.as_deref(),
        Some(sha256_hex(DOWNLOAD_PAYLOAD).as_str())
    );

    server.abort();
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
