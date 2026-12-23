//! Integration tests verifying reopen persistence across all Wave 1 daily-driver domains.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_store::{
    AddressRecord, BrowserStore, ClipboardRecord, ClosedTabRecord, ContainerRecord,
    CredentialMetaRecord, DevToolsBreakpointRecord, DevToolsNetRuleRecord, DevToolsSessionRecord,
    DialogRecord, DownloadRecord, ExtensionRecord, FindBarStateRecord, FramesStateRecord,
    InteractionStateRecord, MediaStateRecord, PasskeyRecord, PdfDocRecord, PrivacyConfigRecord,
    ProfileRecord, PromptItemRecord, ReadingListRecord, RecordingRecord, SearchEngineRecord,
    SitePermissionRecord, StoreError, StoredBookmark, StoredBookmarkFolder, StoredCookieRecord,
    StoredHistoryEntry, StoredSetting, StoredTabGroup, StoredWorkspace, TabMetaRecord,
    WindowRecord,
};
use serde_json::json;

fn temp_db_path(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!(
        "axp-browser-store-{label}-{}-{nanos}.redb",
        std::process::id()
    ))
}

#[test]
fn reopen_persists_bookmarks_and_folders() -> Result<(), StoreError> {
    let path = temp_db_path("bookmarks");
    let folder = StoredBookmarkFolder {
        id: "f-dev".to_owned(),
        name: "Dev".to_owned(),
        parent_id: None,
        order: 1,
        created_at_millis: 100,
    };
    let bookmark = StoredBookmark {
        id: "bm-1".to_owned(),
        title: "Rust Docs".to_owned(),
        url: "https://doc.rust-lang.org/".to_owned(),
        folder_id: Some("f-dev".to_owned()),
        order: 1,
        created_at_millis: 101,
    };
    {
        let store = BrowserStore::open(&path)?;
        store.import_bookmarks(
            std::slice::from_ref(&folder),
            std::slice::from_ref(&bookmark),
        )?;
    }
    {
        let store = BrowserStore::open(&path)?;
        assert_eq!(store.get_bookmark_folder("f-dev")?, Some(folder.clone()));
        assert_eq!(store.get_bookmark("bm-1")?, Some(bookmark.clone()));
        assert_eq!(store.search_bookmarks("rust")?, vec![bookmark.clone()]);
        let (folders, bookmarks) = store.export_bookmarks()?;
        assert_eq!(folders, vec![folder]);
        assert_eq!(bookmarks, vec![bookmark]);
        assert!(store.remove_bookmark("bm-1")?.is_some());
        assert_eq!(store.list_bookmarks()?, vec![]);
        assert!(store.remove_bookmark_folder("f-dev")?.is_some());
        assert_eq!(store.list_bookmark_folders()?, vec![]);
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

#[test]
fn reopen_persists_history_and_closed_history() -> Result<(), StoreError> {
    let path = temp_db_path("history");
    let entry = StoredHistoryEntry {
        id: 1,
        url: "https://example.test/docs".to_owned(),
        title: "Example Docs".to_owned(),
        visited_at_millis: 200,
        visit_count: 2,
        closed: false,
    };
    {
        let store = BrowserStore::open(&path)?;
        store.append_history(&entry)?;
        store.record_closed_history(&entry)?;
    }
    {
        let store = BrowserStore::open(&path)?;
        assert_eq!(store.get_history(1)?, Some(entry.clone()));
        assert_eq!(store.list_history(Some(10))?, vec![entry.clone()]);
        assert_eq!(store.search_history("docs", None)?, vec![entry]);
        let restored = store.take_closed_history()?;
        assert_eq!(restored.as_ref().map(|e| e.closed), Some(true));
        assert_eq!(store.take_closed_history()?, None);
        assert!(store.delete_history_entry(1)?.is_some());
        assert!(store.list_history(None)?.is_empty());
        store.clear_history()?;
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

#[test]
fn reopen_persists_tab_groups_and_workspaces() -> Result<(), StoreError> {
    let path = temp_db_path("tabs-ws");
    let group = StoredTabGroup {
        id: "grp-1".to_owned(),
        title: "Research".to_owned(),
        color: "blue".to_owned(),
        collapsed: false,
        tab_ids: vec![1, 2],
        order: 0,
        saved: true,
    };
    let ws1 = StoredWorkspace {
        id: "ws-1".to_owned(),
        name: "Default".to_owned(),
        active: true,
        tab_ids: vec![1, 2],
        group_ids: vec!["grp-1".to_owned()],
        saved: true,
        updated_at_millis: 300,
    };
    let ws2 = StoredWorkspace {
        id: "ws-2".to_owned(),
        name: "Review".to_owned(),
        active: false,
        tab_ids: vec![3],
        group_ids: vec![],
        saved: true,
        updated_at_millis: 301,
    };
    {
        let store = BrowserStore::open(&path)?;
        store.save_tab_group(&group)?;
        store.save_workspace(&ws1)?;
        store.save_workspace(&ws2)?;
    }
    {
        let store = BrowserStore::open(&path)?;
        assert_eq!(store.get_tab_group("grp-1")?, Some(group.clone()));
        assert_eq!(store.list_tab_groups()?, vec![group]);
        assert_eq!(store.list_workspaces()?.len(), 2);
        let active = store.set_active_workspace("ws-2")?;
        assert_eq!(active.as_ref().map(|w| w.id.as_str()), Some("ws-2"));
        assert_eq!(store.get_workspace("ws-1")?.map(|w| w.active), Some(false));
        assert_eq!(store.get_workspace("ws-2")?.map(|w| w.active), Some(true));
        assert!(store.remove_tab_group("grp-1")?.is_some());
        assert!(store.remove_workspace("ws-2")?.is_some());
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

#[test]
fn reopen_persists_settings_and_reset_clears() -> Result<(), StoreError> {
    let path = temp_db_path("settings");
    let zoom = StoredSetting {
        key: "accessibility.zoom".to_owned(),
        value: json!(125),
        category: "accessibility".to_owned(),
        updated_at_millis: 400,
    };
    {
        let store = BrowserStore::open(&path)?;
        store.set_setting(&zoom)?;
    }
    {
        let store = BrowserStore::open(&path)?;
        assert_eq!(store.get_setting("accessibility.zoom")?, Some(zoom.clone()));
        assert_eq!(store.list_settings()?, vec![zoom.clone()]);
        assert_eq!(store.search_settings("accessibility")?, vec![zoom]);
        store.reset_settings()?;
        assert!(store.list_settings()?.is_empty());
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

#[test]
fn reopen_persists_downloads_profiles_and_windows() -> Result<(), StoreError> {
    let path = temp_db_path("wave2a");
    let dl_active = DownloadRecord {
        id: "dl-1".to_owned(),
        url: "https://example.com/a.bin".to_owned(),
        filename: "a.bin".to_owned(),
        save_path: "/tmp/a.bin".to_owned(),
        mime_type: "application/octet-stream".to_owned(),
        status: "in_progress".to_owned(),
        bytes_received: 512,
        total_bytes: Some(1024),
        sha256: None,
        referrer: Some("https://example.com/".to_owned()),
        dangerous: false,
        dangerous_decision: None,
        created_at_ms: 10,
        updated_at_ms: 11,
    };
    let dl_done = DownloadRecord {
        id: "dl-2".to_owned(),
        status: "completed".to_owned(),
        bytes_received: 1024,
        sha256: Some("abc".to_owned()),
        created_at_ms: 20,
        updated_at_ms: 21,
        ..dl_active.clone()
    };
    let profile = ProfileRecord {
        id: "prof-1".to_owned(),
        name: "Work".to_owned(),
        isolated: true,
        active: true,
        settings_json: "{}".to_owned(),
        created_at_ms: 30,
    };
    let win = WindowRecord {
        id: "win-1".to_owned(),
        profile_id: "prof-1".to_owned(),
        incognito: false,
        focused: true,
        x: 10,
        y: 20,
        width: 1280,
        height: 800,
        state: "normal".to_owned(),
        always_on_top: false,
        pointer_locked: false,
        split_ratio_pct: Some(50),
        split_tab_ids: vec![1, 2],
        tile_layout: None,
        tab_ids: vec![1, 2],
        created_at_ms: 40,
    };
    let closed_win = WindowRecord {
        id: "win-closed".to_owned(),
        created_at_ms: 50,
        ..win.clone()
    };
    {
        let store = BrowserStore::open(&path)?;
        store.put_download(&dl_active)?;
        store.put_download(&dl_done)?;
        store.put_profile(&profile)?;
        store.put_window(&win)?;
        store.put_closed_window(&closed_win)?;
    }
    {
        let store = BrowserStore::open(&path)?;
        assert_eq!(store.get_download("dl-1")?, Some(dl_active.clone()));
        assert_eq!(store.list_downloads()?.len(), 2);
        assert_eq!(store.clear_completed_downloads()?, 1);
        assert_eq!(store.list_downloads()?, vec![dl_active]);
        assert!(store.delete_download("dl-1")?.is_some());

        assert_eq!(store.get_profile("prof-1")?, Some(profile.clone()));
        assert_eq!(store.list_profiles()?, vec![profile]);
        assert!(store.delete_profile("prof-1")?.is_some());

        assert_eq!(store.get_window("win-1")?, Some(win.clone()));
        assert_eq!(store.list_windows()?, vec![win]);
        assert!(store.delete_window("win-1")?.is_some());

        assert_eq!(store.list_closed_windows()?, vec![closed_win.clone()]);
        assert_eq!(store.take_latest_closed_window()?, Some(closed_win));
        assert!(store.list_closed_windows()?.is_empty());
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

#[test]
fn reopen_persists_tabs_meta_search_engines_and_find_bar() -> Result<(), StoreError> {
    let path = temp_db_path("tabs_nav");
    let meta = TabMetaRecord {
        tab_id: 7,
        window_id: "win-1".to_owned(),
        url: "https://example.com".to_owned(),
        title: "Example".to_owned(),
        pinned: true,
        muted: false,
        audible: true,
        discarded: false,
        zoom_pct: 125,
        order_index: 0,
        active: true,
        updated_at_ms: 1000,
    };
    let closed_old = ClosedTabRecord {
        id: "ct-1".to_owned(),
        tab_id: 3,
        window_id: "win-1".to_owned(),
        url: "https://old.example".to_owned(),
        title: "Old".to_owned(),
        closed_at_ms: 100,
    };
    let closed_new = ClosedTabRecord {
        id: "ct-2".to_owned(),
        tab_id: 4,
        window_id: "win-1".to_owned(),
        url: "https://new.example".to_owned(),
        title: "New".to_owned(),
        closed_at_ms: 200,
    };
    let engine = SearchEngineRecord {
        id: "eng-1".to_owned(),
        name: "DuckDuckGo".to_owned(),
        keyword: "ddg".to_owned(),
        url_template: "https://duckduckgo.com/?q=%s".to_owned(),
        is_default: true,
    };
    let find_bar = FindBarStateRecord {
        tab_id: 7,
        open: true,
        query: "example".to_owned(),
        match_case: false,
        whole_word: true,
        match_count: 3,
        active_index: 1,
    };
    {
        let store = BrowserStore::open(&path)?;
        store.put_tab_meta(&meta)?;
        store.put_closed_tab(&closed_old)?;
        store.put_closed_tab(&closed_new)?;
        store.put_search_engine(&engine)?;
        store.put_find_bar(&find_bar)?;
    }
    {
        let store = BrowserStore::open(&path)?;
        assert_eq!(store.get_tab_meta(7)?, Some(meta.clone()));
        assert_eq!(store.list_tab_meta()?, vec![meta]);
        assert!(store.delete_tab_meta(7)?.is_some());
        assert_eq!(store.get_tab_meta(7)?, None);

        assert_eq!(
            store.list_closed_tabs()?,
            vec![closed_new.clone(), closed_old]
        );
        assert_eq!(store.take_latest_closed_tab()?, Some(closed_new));
        assert_eq!(store.list_closed_tabs()?.len(), 1);

        assert_eq!(store.get_search_engine("eng-1")?, Some(engine.clone()));
        assert_eq!(store.list_search_engines()?, vec![engine]);
        assert!(store.delete_search_engine("eng-1")?.is_some());
        assert_eq!(store.get_search_engine("eng-1")?, None);

        assert_eq!(store.get_find_bar(7)?, Some(find_bar.clone()));
        assert!(store.delete_find_bar(7)?.is_some());
        assert_eq!(store.get_find_bar(7)?, None);
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

#[test]
fn reopen_persists_devtools_sessions_breakpoints_and_rules() -> Result<(), StoreError> {
    let path = temp_db_path("devtools");
    let session = DevToolsSessionRecord {
        tab_id: 42,
        open: true,
        active_panel: "network".to_owned(),
        debugger_enabled: true,
        paused: false,
        throttle_profile: Some("slow-3g".to_owned()),
        intercept_enabled: true,
        coverage_active: false,
        perf_recording: false,
        emulation: json!({"device": "mobile", "dpr": 2}),
        console_entries: vec![json!({"level": "log", "text": "hello"})],
        network_entries: vec![json!({"url": "https://example.com", "status": 200})],
        updated_at_ms: 1_700_000_000_123,
    };
    let bp = DevToolsBreakpointRecord {
        id: "bp-1".to_owned(),
        tab_id: 42,
        url: "https://example.com/app.js".to_owned(),
        line: 12,
        column: 4,
        condition: Some("x > 0".to_owned()),
        enabled: true,
    };
    let rule = DevToolsNetRuleRecord {
        id: "rule-1".to_owned(),
        tab_id: 42,
        url_pattern: "https://example.com/api/*".to_owned(),
        action: "mock".to_owned(),
        status_code: 200,
        body: r#"{"ok":true}"#.to_owned(),
        headers: json!({"content-type": "application/json"}),
    };
    {
        let store = BrowserStore::open(&path)?;
        store.put_devtools_session(&session)?;
        store.put_devtools_breakpoint(&bp)?;
        store.put_devtools_net_rule(&rule)?;
    }
    {
        let store = BrowserStore::open(&path)?;
        assert_eq!(store.get_devtools_session(42)?, Some(session.clone()));
        assert_eq!(store.list_devtools_sessions()?, vec![session]);

        assert_eq!(store.list_devtools_breakpoints(Some(42))?, vec![bp.clone()]);
        assert_eq!(store.list_devtools_breakpoints(Some(99))?, vec![]);
        assert_eq!(store.list_devtools_breakpoints(None)?, vec![bp.clone()]);
        assert_eq!(store.delete_devtools_breakpoint("bp-1")?, Some(bp));
        assert_eq!(store.list_devtools_breakpoints(None)?, vec![]);

        assert_eq!(store.list_devtools_net_rules(Some(42))?, vec![rule.clone()]);
        assert_eq!(store.list_devtools_net_rules(Some(99))?, vec![]);
        assert_eq!(store.list_devtools_net_rules(None)?, vec![rule.clone()]);
        assert_eq!(store.delete_devtools_net_rule("rule-1")?, Some(rule));
        assert_eq!(store.list_devtools_net_rules(None)?, vec![]);
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

#[test]
fn reopen_persists_clipboard_dialogs_and_interaction_state() -> Result<(), StoreError> {
    let path = temp_db_path("interaction");
    let clipboard = ClipboardRecord {
        id: "default".to_owned(),
        text: Some("hello world".to_owned()),
        html: Some("<b>hello world</b>".to_owned()),
        image_mime: Some("image/png".to_owned()),
        image_bytes_len: 128,
        files: vec!["/tmp/sample.txt".to_owned()],
        formats: vec!["text/plain".to_owned(), "text/html".to_owned()],
        updated_at_ms: 1_700_000_001_000,
    };
    let dialog = DialogRecord {
        tab_id: 11,
        open: true,
        kind: "prompt".to_owned(),
        message: "Enter name".to_owned(),
        default_prompt: Some("alice".to_owned()),
        last_action: Some("accept".to_owned()),
        last_response: Some("bob".to_owned()),
        updated_at_ms: 1_700_000_001_001,
    };
    let state = InteractionStateRecord {
        tab_id: 11,
        focused_target: Some("#email".to_owned()),
        selection_text: "selected text".to_owned(),
        context_menu_open: true,
        context_menu_items: vec!["Copy".to_owned(), "Paste".to_owned()],
        ime_active: true,
        ime_text: "nihongo".to_owned(),
        form_values: json!({"email": "bob@example.com"}),
        updated_at_ms: 1_700_000_001_002,
    };
    {
        let store = BrowserStore::open(&path)?;
        store.put_clipboard(&clipboard)?;
        store.put_dialog(&dialog)?;
        store.put_interaction_state(&state)?;
    }
    {
        let store = BrowserStore::open(&path)?;
        assert_eq!(store.get_clipboard("default")?, Some(clipboard));
        assert_eq!(store.get_clipboard("missing")?, None);

        assert_eq!(store.get_dialog(11)?, Some(dialog.clone()));
        assert_eq!(store.get_dialog(99)?, None);
        assert_eq!(store.list_dialogs()?, vec![dialog]);

        assert_eq!(store.get_interaction_state(11)?, Some(state.clone()));
        assert_eq!(store.get_interaction_state(99)?, None);
        assert_eq!(store.list_interaction_states()?, vec![state]);
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

#[test]
fn reopen_persists_wave4a_media_reading_list_and_frames() -> Result<(), StoreError> {
    let path = temp_db_path("wave4a");
    let media = MediaStateRecord {
        tab_id: "tab-42".into(),
        muted: true,
        volume: 0.5,
        playback_rate: 1.25,
        captions_enabled: true,
        caption_track: Some("en".into()),
        pip_active: true,
        fullscreen: false,
        audio_output_device: Some("speakers-1".into()),
        camera_device: None,
        microphone_device: None,
        cast_target: Some("tv-living".into()),
        display_sharing: false,
        updated_at_ms: 1_700_000_000_001,
    };
    let item = ReadingListRecord {
        id: "rl-1".into(),
        url: "https://example.com/article".into(),
        title: "Example Article".into(),
        read: false,
        added_at_ms: 1_700_000_000_002,
        updated_at_ms: 1_700_000_000_002,
    };
    let frames = FramesStateRecord {
        tab_id: "tab-42".into(),
        active_iframe_id: Some("iframe-1".into()),
        active_shadow_root_id: Some("shadow-1".into()),
        allowed_popup_origins: vec!["https://allowed.example".into()],
        blocked_popup_origins: vec!["https://blocked.example".into()],
        bypass_service_worker: true,
        updated_at_ms: 1_700_000_000_003,
    };
    {
        let store = BrowserStore::open(&path)?;
        store.put_media_state(&media)?;
        store.put_reading_list_item(&item)?;
        store.put_frames_state(&frames)?;
    }
    {
        let store = BrowserStore::open(&path)?;
        assert_eq!(store.get_media_state("tab-42")?, Some(media.clone()));
        assert_eq!(store.get_media_state("missing")?, None);
        assert_eq!(store.list_media_states()?, vec![media]);

        assert_eq!(store.get_reading_list_item("rl-1")?, Some(item.clone()));
        assert_eq!(store.get_reading_list_item("missing")?, None);
        assert_eq!(store.list_reading_list()?, vec![item]);
        assert!(store.delete_reading_list_item("rl-1")?);
        assert!(!store.delete_reading_list_item("rl-1")?);
        assert_eq!(store.get_reading_list_item("rl-1")?, None);

        assert_eq!(store.get_frames_state("tab-42")?, Some(frames.clone()));
        assert_eq!(store.get_frames_state("missing")?, None);
        assert_eq!(store.list_frames_states()?, vec![frames]);
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

#[test]
fn reopen_persists_wave4b_privacy_cookies_containers_and_passkeys() -> Result<(), StoreError> {
    let path = temp_db_path("wave4b");
    let privacy = PrivacyConfigRecord {
        tracking_protection_mode: "strict".into(),
        content_blocker_enabled: true,
        content_blocker_disabled_sites: vec!["example.org".into()],
        content_blocker_rules: vec!["||ads.example^".into()],
        doh_enabled: true,
        doh_provider: "https://dns.example/dns-query".into(),
        proxy_mode: "manual".into(),
        proxy_url: "http://127.0.0.1:8080".into(),
        proxy_bypass: vec!["localhost".into()],
        tls_exceptions: vec!["internal.local".into()],
        referrer_policy: "strict-origin-when-cross-origin".into(),
        third_party_cookie_exceptions: vec!["sso.example".into()],
        updated_at_ms: 1_700_000_001_000,
    };
    let cookie_a = StoredCookieRecord {
        key: "example.com|session".into(),
        domain: "example.com".into(),
        name: "session".into(),
        value: "abc".into(),
        path: "/".into(),
        secure: true,
        http_only: true,
        same_site: "Lax".into(),
        expires_ms: Some(1_800_000_000_000),
    };
    let cookie_b = StoredCookieRecord {
        key: "other.com|prefs".into(),
        domain: "other.com".into(),
        name: "prefs".into(),
        value: "dark".into(),
        path: "/".into(),
        secure: false,
        http_only: false,
        same_site: "None".into(),
        expires_ms: None,
    };
    let container = ContainerRecord {
        id: "ctr-work".into(),
        name: "Work".into(),
        color: "#0066cc".into(),
        assigned_tabs: vec!["tab-1".into()],
        created_at_ms: 1_700_000_001_001,
    };
    let passkey = PasskeyRecord {
        id: "pk-1".into(),
        rp_id: "example.com".into(),
        user_name: "alice".into(),
        label: "Laptop".into(),
        created_at_ms: 1_700_000_001_002,
    };
    {
        let store = BrowserStore::open(&path)?;
        store.put_privacy_config(&privacy)?;
        store.put_cookie(&cookie_a)?;
        store.put_cookie(&cookie_b)?;
        store.put_container(&container)?;
        store.put_passkey(&passkey)?;
    }
    {
        let store = BrowserStore::open(&path)?;
        assert_eq!(store.get_privacy_config()?, Some(privacy));

        assert_eq!(store.list_cookies()?.len(), 2);
        assert_eq!(store.clear_cookies(Some("example.com"))?, 1);
        assert_eq!(store.list_cookies()?, vec![cookie_b.clone()]);
        assert!(store.delete_cookie(&cookie_b.key)?);
        assert!(!store.delete_cookie(&cookie_b.key)?);
        assert_eq!(store.clear_cookies(None)?, 0);

        assert_eq!(store.get_container("ctr-work")?, Some(container.clone()));
        assert_eq!(store.get_container("missing")?, None);
        assert_eq!(store.list_containers()?, vec![container]);
        assert!(store.delete_container("ctr-work")?);
        assert!(!store.delete_container("ctr-work")?);

        assert_eq!(store.get_passkey("pk-1")?, Some(passkey.clone()));
        assert_eq!(store.get_passkey("missing")?, None);
        assert_eq!(store.list_passkeys()?, vec![passkey]);
        assert!(store.delete_passkey("pk-1")?);
        assert!(!store.delete_passkey("pk-1")?);
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

#[test]
fn reopen_persists_wave5a_records() -> Result<(), StoreError> {
    let path = temp_db_path("wave5a");
    let cred = CredentialMetaRecord {
        id: "cred-1".into(),
        origin: "https://example.com".into(),
        username: "alice".into(),
        label: "Personal".into(),
        updated_at_ms: 1_700_000_002_000,
    };
    let addr = AddressRecord {
        id: "addr-1".into(),
        full_name: "Alice Example".into(),
        street: "1 Main St".into(),
        city: "Metropolis".into(),
        postal_code: "10001".into(),
        country: "US".into(),
        email: "alice@example.com".into(),
        phone: "+1-555-0100".into(),
        updated_at_ms: 1_700_000_002_001,
    };
    let prompt = PromptItemRecord {
        id: "prm-1".into(),
        kind: "permission".into(),
        origin: "https://example.com".into(),
        title: "Camera access".into(),
        body: "Allow camera?".into(),
        status: "pending".into(),
        created_at_ms: 1_700_000_002_002,
    };
    let perm_a = SitePermissionRecord {
        key: "https://example.com|camera".into(),
        origin: "https://example.com".into(),
        permission: "camera".into(),
        decision: "allow".into(),
        updated_at_ms: 1_700_000_002_003,
    };
    let perm_b = SitePermissionRecord {
        key: "https://other.test|notifications".into(),
        origin: "https://other.test".into(),
        permission: "notifications".into(),
        decision: "deny".into(),
        updated_at_ms: 1_700_000_002_004,
    };
    {
        let store = BrowserStore::open(&path)?;
        store.put_credential_meta(&cred)?;
        store.put_address(&addr)?;
        store.put_prompt_item(&prompt)?;
        store.put_site_permission(&perm_a)?;
        store.put_site_permission(&perm_b)?;
    }
    {
        let store = BrowserStore::open(&path)?;
        assert_eq!(store.get_credential_meta("cred-1")?, Some(cred.clone()));
        assert_eq!(store.get_credential_meta("missing")?, None);
        assert_eq!(store.list_credentials_meta()?, vec![cred]);
        assert!(store.delete_credential_meta("cred-1")?);
        assert!(!store.delete_credential_meta("cred-1")?);

        assert_eq!(store.get_address("addr-1")?, Some(addr.clone()));
        assert_eq!(store.get_address("missing")?, None);
        assert_eq!(store.list_addresses()?, vec![addr]);
        assert!(store.delete_address("addr-1")?);
        assert!(!store.delete_address("addr-1")?);

        assert_eq!(store.get_prompt_item("prm-1")?, Some(prompt.clone()));
        assert_eq!(store.get_prompt_item("missing")?, None);
        assert_eq!(store.list_prompt_items()?, vec![prompt]);
        assert!(store.delete_prompt_item("prm-1")?);
        assert!(!store.delete_prompt_item("prm-1")?);

        assert_eq!(store.list_site_permissions()?.len(), 2);
        assert_eq!(
            store.get_site_permission(&perm_a.key)?,
            Some(perm_a.clone())
        );
        assert_eq!(
            store.clear_site_permissions(Some("https://example.com"))?,
            1
        );
        assert_eq!(store.list_site_permissions()?, vec![perm_b.clone()]);
        assert!(store.delete_site_permission(&perm_b.key)?);
        assert!(!store.delete_site_permission(&perm_b.key)?);
        assert_eq!(store.clear_site_permissions(None)?, 0);
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

#[test]
fn reopen_persists_wave5b_records() -> Result<(), StoreError> {
    let path = temp_db_path("wave5b");
    let ext = ExtensionRecord {
        id: "ext-1".into(),
        name: "Reader Helper".into(),
        version: "1.2.3".into(),
        enabled: true,
        permissions: vec!["tabs".into(), "storage".into()],
        config: json!({ "theme": "dark" }),
        installed_at_ms: 1_700_000_003_000,
    };
    let pdf = PdfDocRecord {
        id: "pdf-1".into(),
        source: "https://example.com/spec.pdf".into(),
        title: "Spec".into(),
        page_count: 12,
        current_page: 3,
        zoom: 1.25,
        rotation: 90,
        annotations: vec![json!({ "page": 3, "note": "check" })],
        form_fields: json!({ "signer": "alice" }),
        updated_at_ms: 1_700_000_003_001,
    };
    let rec = RecordingRecord {
        id: "rec-1".into(),
        tab_id: "tab-1".into(),
        status: "stopped".into(),
        frame_count: 42,
        artifact_uri: Some("file:///tmp/rec-1.webm".into()),
        started_at_ms: 1_700_000_003_002,
        updated_at_ms: 1_700_000_003_003,
    };
    {
        let store = BrowserStore::open(&path)?;
        store.put_extension(&ext)?;
        store.put_pdf_doc(&pdf)?;
        store.put_recording(&rec)?;
    }
    {
        let store = BrowserStore::open(&path)?;
        assert_eq!(store.get_extension("ext-1")?, Some(ext.clone()));
        assert_eq!(store.get_extension("missing")?, None);
        assert_eq!(store.list_extensions()?, vec![ext]);
        assert!(store.delete_extension("ext-1")?);
        assert!(!store.delete_extension("ext-1")?);

        assert_eq!(store.get_pdf_doc("pdf-1")?, Some(pdf.clone()));
        assert_eq!(store.get_pdf_doc("missing")?, None);
        assert_eq!(store.list_pdf_docs()?, vec![pdf]);
        assert!(store.delete_pdf_doc("pdf-1")?);
        assert!(!store.delete_pdf_doc("pdf-1")?);

        assert_eq!(store.get_recording("rec-1")?, Some(rec.clone()));
        assert_eq!(store.get_recording("missing")?, None);
        assert_eq!(store.list_recordings()?, vec![rec]);
        assert!(store.delete_recording("rec-1")?);
        assert!(!store.delete_recording("rec-1")?);
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}
