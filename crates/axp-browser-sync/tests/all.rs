//! Integration tests for axp-browser-sync.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_sync::{
    InMemorySyncBackend, LocalDirBackend, MasterSyncKey, SyncEngine, SyncError, SyncMode,
};

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id();
    std::env::temp_dir().join(format!("axp-sync-it-{label}-{pid}-{nanos}"))
}

#[test]
fn two_device_local_dir_sync_converges_bookmarks_and_settings() {
    let sync_dir = unique_temp_dir("two-device");
    let master = MasterSyncKey::generate().unwrap_or_else(|e| panic!("keygen failed: {e}"));

    let backend_a =
        LocalDirBackend::new(&sync_dir).unwrap_or_else(|e| panic!("backend_a failed: {e}"));
    let backend_b =
        LocalDirBackend::new(&sync_dir).unwrap_or_else(|e| panic!("backend_b failed: {e}"));

    let mut dev_a = SyncEngine::new(SyncMode::Enabled, &master, "default", "laptop", backend_a)
        .unwrap_or_else(|e| panic!("dev_a init failed: {e}"));
    let mut dev_b = SyncEngine::new(SyncMode::Enabled, &master, "default", "desktop", backend_b)
        .unwrap_or_else(|e| panic!("dev_b init failed: {e}"));

    dev_a
        .add_bookmark("https://rust-lang.org", 100)
        .unwrap_or_else(|e| panic!("add bookmark failed: {e}"));
    dev_a
        .set_setting("theme", "dark", 101)
        .unwrap_or_else(|e| panic!("set theme failed: {e}"));
    dev_a
        .push_delta(102)
        .unwrap_or_else(|e| panic!("dev_a push failed: {e}"));

    let pulled_b = dev_b
        .pull_and_merge(105)
        .unwrap_or_else(|e| panic!("dev_b pull failed: {e}"));
    assert_eq!(pulled_b, 1);
    assert!(
        dev_b
            .state()
            .bookmarks
            .contains(&"https://rust-lang.org".to_owned())
    );
    assert_eq!(
        dev_b.state().settings.get("theme"),
        Some(&"dark".to_owned())
    );

    // Concurrent edits: A re-adds bookmark and updates font_size; B removes bookmark and updates theme.
    dev_a
        .add_bookmark("https://rust-lang.org", 110)
        .unwrap_or_else(|e| panic!("dev_a re-add failed: {e}"));
    dev_a
        .set_setting("font_size", "16", 111)
        .unwrap_or_else(|e| panic!("dev_a set font_size failed: {e}"));
    dev_a
        .push_delta(112)
        .unwrap_or_else(|e| panic!("dev_a push 2 failed: {e}"));

    dev_b
        .remove_bookmark("https://rust-lang.org", 110)
        .unwrap_or_else(|e| panic!("dev_b remove failed: {e}"));
    dev_b
        .set_setting("theme", "light", 115)
        .unwrap_or_else(|e| panic!("dev_b set theme failed: {e}"));
    dev_b
        .push_delta(116)
        .unwrap_or_else(|e| panic!("dev_b push failed: {e}"));

    // Pull remaining segments on both devices.
    let _ = dev_a
        .pull_and_merge(120)
        .unwrap_or_else(|e| panic!("dev_a pull failed: {e}"));
    let _ = dev_b
        .pull_and_merge(120)
        .unwrap_or_else(|e| panic!("dev_b pull failed: {e}"));

    // Both devices must converge to the exact same state.
    assert_eq!(dev_a.state().bookmarks, dev_b.state().bookmarks);
    assert_eq!(dev_a.state().settings, dev_b.state().settings);
    assert!(
        dev_a
            .state()
            .bookmarks
            .contains(&"https://rust-lang.org".to_owned())
    );
    assert_eq!(
        dev_a.state().settings.get("theme"),
        Some(&"light".to_owned())
    );
    assert_eq!(
        dev_a.state().settings.get("font_size"),
        Some(&"16".to_owned())
    );

    let _ = fs::remove_dir_all(&sync_dir);
}

#[test]
fn disabled_mode_and_ephemeral_profiles_are_rejected() {
    let master = MasterSyncKey::generate().unwrap_or_else(|e| panic!("keygen failed: {e}"));

    let ephemeral_res = SyncEngine::new(
        SyncMode::Enabled,
        &master,
        "ephemeral:incognito-1",
        "laptop",
        InMemorySyncBackend::new(),
    );
    assert!(matches!(
        ephemeral_res,
        Err(SyncError::EphemeralProfileForbidden { .. })
    ));

    let mut disabled = SyncEngine::new(
        SyncMode::default(),
        &master,
        "default",
        "laptop",
        InMemorySyncBackend::new(),
    )
    .unwrap_or_else(|e| panic!("init failed: {e}"));
    assert_eq!(disabled.mode(), SyncMode::Disabled);
    assert!(matches!(
        disabled.add_bookmark("https://example.com", 1),
        Err(SyncError::Disabled)
    ));
    assert!(matches!(disabled.push_delta(2), Err(SyncError::Disabled)));
    assert!(matches!(
        disabled.pull_and_merge(3),
        Err(SyncError::Disabled)
    ));
}

#[test]
fn concurrent_multi_device_segments_do_not_skip_lower_seqs() {
    let sync_dir = unique_temp_dir("multi-device-concurrent");
    let master = MasterSyncKey::generate().unwrap_or_else(|e| panic!("keygen failed: {e}"));

    let make_dev = |device_id: &str| {
        let backend =
            LocalDirBackend::new(&sync_dir).unwrap_or_else(|e| panic!("backend failed: {e}"));
        SyncEngine::new(SyncMode::Enabled, &master, "default", device_id, backend)
            .unwrap_or_else(|e| panic!("engine init failed: {e}"))
    };

    let mut dev_a = make_dev("dev-a");
    let mut dev_b = make_dev("dev-b");
    let mut dev_c = make_dev("dev-c");

    // Device A pushes seq=1 and seq=2 and pulls them into its own cursors.
    dev_a
        .add_bookmark("https://a1.example", 10)
        .unwrap_or_else(|e| panic!("a1 bookmark failed: {e}"));
    dev_a
        .set_setting("k_a1", "v1", 10)
        .unwrap_or_else(|e| panic!("a1 setting failed: {e}"));
    dev_a
        .push_delta(10)
        .unwrap_or_else(|e| panic!("a push 1 failed: {e}"));

    dev_a
        .add_bookmark("https://a2.example", 11)
        .unwrap_or_else(|e| panic!("a2 bookmark failed: {e}"));
    dev_a
        .set_setting("k_a2", "v2", 11)
        .unwrap_or_else(|e| panic!("a2 setting failed: {e}"));
    dev_a
        .push_delta(11)
        .unwrap_or_else(|e| panic!("a push 2 failed: {e}"));

    let pulled_a1 = dev_a
        .pull_and_merge(12)
        .unwrap_or_else(|e| panic!("a pull 1 failed: {e}"));
    assert_eq!(pulled_a1, 2);

    // Concurrently, Device B uploads seq=1 and seq=2, and Device C uploads seq=1.
    dev_b
        .add_bookmark("https://b1.example", 20)
        .unwrap_or_else(|e| panic!("b1 bookmark failed: {e}"));
    dev_b
        .set_setting("k_b1", "vb1", 20)
        .unwrap_or_else(|e| panic!("b1 setting failed: {e}"));
    dev_b
        .push_delta(20)
        .unwrap_or_else(|e| panic!("b push 1 failed: {e}"));

    dev_b
        .add_bookmark("https://b2.example", 21)
        .unwrap_or_else(|e| panic!("b2 bookmark failed: {e}"));
    dev_b
        .set_setting("k_b2", "vb2", 21)
        .unwrap_or_else(|e| panic!("b2 setting failed: {e}"));
    dev_b
        .push_delta(21)
        .unwrap_or_else(|e| panic!("b push 2 failed: {e}"));

    dev_c
        .add_bookmark("https://c1.example", 30)
        .unwrap_or_else(|e| panic!("c1 bookmark failed: {e}"));
    dev_c
        .set_setting("k_c1", "vc1", 30)
        .unwrap_or_else(|e| panic!("c1 setting failed: {e}"));
    dev_c
        .push_delta(30)
        .unwrap_or_else(|e| panic!("c push 1 failed: {e}"));

    // Device A must pull all 3 concurrent remote segments (dev-b:1, dev-b:2, dev-c:1).
    let pulled_a2 = dev_a
        .pull_and_merge(40)
        .unwrap_or_else(|e| panic!("a pull 2 failed: {e}"));
    assert_eq!(pulled_a2, 3);

    for url in [
        "https://a1.example",
        "https://a2.example",
        "https://b1.example",
        "https://b2.example",
        "https://c1.example",
    ] {
        assert!(
            dev_a.state().bookmarks.contains(&url.to_owned()),
            "missing bookmark {url}"
        );
    }
    assert_eq!(dev_a.state().settings.get("k_a1"), Some(&"v1".to_owned()));
    assert_eq!(dev_a.state().settings.get("k_a2"), Some(&"v2".to_owned()));
    assert_eq!(dev_a.state().settings.get("k_b1"), Some(&"vb1".to_owned()));
    assert_eq!(dev_a.state().settings.get("k_b2"), Some(&"vb2".to_owned()));
    assert_eq!(dev_a.state().settings.get("k_c1"), Some(&"vc1".to_owned()));

    let _ = fs::remove_dir_all(&sync_dir);
}
