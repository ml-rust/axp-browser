//! Integration tests for axp-browser-sync.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axp_browser_sync::{
    EncryptedSegment, HttpSyncConfig, InMemorySyncBackend, LanPairBackend, LanPairServer,
    LocalDirBackend, MasterSyncKey, PairingCode, SelfHostedHttpBackend, SyncBackend, SyncEngine,
    SyncError, SyncMode, WebDavBackend,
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

struct MockHttpRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl MockHttpRequest {
    fn header(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| k == &lower)
            .map(|(_, v)| v.as_str())
    }
}

fn read_mock_http_request(stream: &mut std::net::TcpStream) -> Option<MockHttpRequest> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).ok()? == 0 {
        return None;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let mut headers = Vec::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            let lower = name.trim().to_ascii_lowercase();
            let val = value.trim().to_owned();
            if lower == "content-length" {
                content_length = val.parse::<usize>().unwrap_or(0);
            }
            headers.push((lower, val));
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).ok()?;
    }
    Some(MockHttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn write_mock_http_response(
    stream: &mut std::net::TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) {
    let reason = match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        207 => "Multi-Status",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Status",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn spawn_webdav_mock() -> Result<(String, thread::JoinHandle<()>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let objects: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let collections: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let handle = thread::spawn(move || {
        for stream_res in listener.incoming().take(16) {
            let Ok(mut stream) = stream_res else {
                break;
            };
            let Some(req) = read_mock_http_request(&mut stream) else {
                continue;
            };
            match req.method.as_str() {
                "MKCOL" => {
                    if let Ok(mut cols) = collections.lock() {
                        if cols.contains(&req.path) {
                            write_mock_http_response(&mut stream, 405, "text/plain", b"exists");
                        } else {
                            cols.push(req.path);
                            write_mock_http_response(&mut stream, 201, "text/plain", b"created");
                        }
                    }
                }
                "PUT" => {
                    if let Ok(mut map) = objects.lock() {
                        map.insert(req.path, req.body);
                    }
                    write_mock_http_response(&mut stream, 201, "text/plain", b"stored");
                }
                "PROPFIND" => {
                    let mut xml =
                        String::from(r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">"#);
                    if let Ok(map) = objects.lock() {
                        for key in map.keys() {
                            if key.starts_with(&req.path) {
                                xml.push_str("<d:response><d:href>");
                                xml.push_str(key);
                                xml.push_str("</d:href></d:response>");
                            }
                        }
                    }
                    xml.push_str("</d:multistatus>");
                    write_mock_http_response(&mut stream, 207, "application/xml", xml.as_bytes());
                }
                "GET" => {
                    let found = objects
                        .lock()
                        .ok()
                        .and_then(|map| map.get(&req.path).cloned());
                    match found {
                        Some(data) => {
                            write_mock_http_response(&mut stream, 200, "application/json", &data);
                        }
                        None => {
                            write_mock_http_response(&mut stream, 404, "text/plain", b"not found");
                        }
                    }
                }
                _ => {
                    write_mock_http_response(&mut stream, 405, "text/plain", b"unsupported");
                }
            }
        }
    });
    Ok((format!("http://{addr}/dav"), handle))
}

fn sample_encrypted_segment(profile_id: &str, device_id: &str, seq: u64) -> EncryptedSegment {
    EncryptedSegment {
        schema_ver: 1,
        profile_id: profile_id.to_owned(),
        device_id: device_id.to_owned(),
        segment_seq: seq,
        nonce: [seq as u8; 12],
        ciphertext: vec![0x42; 24],
    }
}

#[test]
fn webdav_backend_push_and_pull_roundtrip_over_loopback() -> Result<(), Box<dyn std::error::Error>>
{
    let (base_url, _handle) = spawn_webdav_mock()?;
    let config = HttpSyncConfig::new(base_url)
        .with_allow_loopback_http(true)
        .with_timeout(Duration::from_secs(5));
    let backend = WebDavBackend::new(config)?;

    let seg1 = sample_encrypted_segment("default", "dev-a", 1);
    let seg2 = sample_encrypted_segment("default", "dev-b", 2);
    backend.push_segment(&seg1)?;
    backend.push_segment(&seg2)?;

    let all = backend.pull_segments_since("default", &BTreeMap::new())?;
    assert_eq!(all, vec![seg1.clone(), seg2.clone()]);

    let mut cursors = BTreeMap::new();
    cursors.insert("dev-a".to_owned(), 1);
    let newer = backend.pull_segments_since("default", &cursors)?;
    assert_eq!(newer, vec![seg2]);
    Ok(())
}

#[test]
fn webdav_backend_rejects_plaintext_non_loopback_http() {
    let remote = HttpSyncConfig::new("http://sync.example.com/dav").with_allow_loopback_http(true);
    assert!(matches!(
        WebDavBackend::new(remote),
        Err(SyncError::Backend { .. })
    ));

    let loopback_denied = HttpSyncConfig::new("http://127.0.0.1:8080/dav");
    assert!(matches!(
        WebDavBackend::new(loopback_denied),
        Err(SyncError::Backend { .. })
    ));
}

#[test]
fn self_hosted_http_backend_push_pull_and_bearer_auth() -> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let store: Arc<Mutex<Vec<EncryptedSegment>>> = Arc::new(Mutex::new(Vec::new()));
    let expected_auth = "Bearer secret-token-123".to_owned();

    let handle = thread::spawn(move || {
        for stream_res in listener.incoming().take(3) {
            let Ok(mut stream) = stream_res else {
                break;
            };
            let Some(req) = read_mock_http_request(&mut stream) else {
                continue;
            };
            if req.header("authorization") != Some(expected_auth.as_str()) {
                write_mock_http_response(&mut stream, 401, "text/plain", b"unauthorized");
                continue;
            }
            if req.method == "PUT" && req.path.starts_with("/v1/profiles/") {
                if let Ok(seg) = serde_json::from_slice::<EncryptedSegment>(&req.body)
                    && let Ok(mut guard) = store.lock()
                {
                    guard.push(seg);
                    write_mock_http_response(&mut stream, 201, "application/json", b"{}");
                }
            } else if req.method == "POST" && req.path.ends_with("/segments/pull") {
                let segments = store.lock().map(|g| g.clone()).unwrap_or_default();
                let payload = serde_json::json!({ "segments": segments }).to_string();
                write_mock_http_response(&mut stream, 200, "application/json", payload.as_bytes());
            } else {
                write_mock_http_response(&mut stream, 404, "text/plain", b"not found");
            }
        }
    });

    let base_url = format!("http://{addr}");
    let bad_cfg = HttpSyncConfig::new(&base_url)
        .with_allow_loopback_http(true)
        .with_bearer_token("wrong-token");
    let bad_backend = SelfHostedHttpBackend::new(bad_cfg)?;
    let seg = sample_encrypted_segment("work", "laptop", 1);
    assert!(matches!(
        bad_backend.push_segment(&seg),
        Err(SyncError::Backend { .. })
    ));

    let good_cfg = HttpSyncConfig::new(&base_url)
        .with_allow_loopback_http(true)
        .with_bearer_token("secret-token-123");
    let good_backend = SelfHostedHttpBackend::new(good_cfg)?;
    good_backend.push_segment(&seg)?;
    let pulled = good_backend.pull_segments_since("work", &BTreeMap::new())?;
    assert_eq!(pulled, vec![seg]);

    let _ = handle.join();
    Ok(())
}

#[test]
fn lan_pair_backend_authenticated_exchange_and_wrong_code_rejection()
-> Result<(), Box<dyn std::error::Error>> {
    let code = PairingCode::generate()?;
    let wrong_code = PairingCode::generate()?;
    let server = LanPairServer::bind("127.0.0.1:0".parse()?, code.clone())?;
    let addr = server.local_addr()?;

    let handle = thread::spawn(move || {
        for _ in 0..3 {
            let _ = server.accept_one();
        }
    });

    let client = LanPairBackend::new(addr, code);
    let seg = sample_encrypted_segment("default", "phone", 1);
    client.push_segment(&seg)?;

    let wrong_client = LanPairBackend::new(addr, wrong_code);
    assert!(
        wrong_client
            .pull_segments_since("default", &BTreeMap::new())
            .is_err()
    );

    let pulled = client.pull_segments_since("default", &BTreeMap::new())?;
    assert_eq!(pulled, vec![seg]);

    let _ = handle.join();
    Ok(())
}

#[test]
fn sync_engine_checkpoint_restore_with_remote_backend() -> Result<(), Box<dyn std::error::Error>> {
    let (base_url, _handle) = spawn_webdav_mock()?;
    let master = MasterSyncKey::generate()?;
    let make_backend = || -> Result<WebDavBackend, SyncError> {
        WebDavBackend::new(
            HttpSyncConfig::new(&base_url)
                .with_allow_loopback_http(true)
                .with_timeout(Duration::from_secs(5)),
        )
    };

    let mut dev_a = SyncEngine::new(
        SyncMode::Enabled,
        &master,
        "default",
        "dev-a",
        make_backend()?,
    )?;
    dev_a.add_bookmark("https://example.org", 10)?;
    dev_a.push_delta(11)?;

    let mut dev_b = SyncEngine::new(
        SyncMode::Enabled,
        &master,
        "default",
        "dev-b",
        make_backend()?,
    )?;
    let first_pull = dev_b.pull_and_merge(20)?;
    assert_eq!(first_pull, 1);
    let checkpoint = dev_b.checkpoint();

    let mut restored_b = SyncEngine::new(
        SyncMode::Enabled,
        &master,
        "default",
        "dev-b",
        make_backend()?,
    )?;
    restored_b.restore_checkpoint(checkpoint);
    let second_pull = restored_b.pull_and_merge(25)?;
    assert_eq!(second_pull, 0);

    dev_a.add_bookmark("https://rust-lang.org", 30)?;
    dev_a.push_delta(31)?;
    let third_pull = restored_b.pull_and_merge(35)?;
    assert_eq!(third_pull, 1);
    assert!(
        restored_b
            .state()
            .bookmarks
            .contains(&"https://rust-lang.org".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn sync_scheduler_converges_two_engines_and_shuts_down_cleanly()
-> Result<(), Box<dyn std::error::Error>> {
    use axp_browser_sync::{SyncScheduler, SyncSchedulerConfig};

    let sync_dir = unique_temp_dir("scheduler");
    let master = MasterSyncKey::generate()?;
    let engine_a = Arc::new(Mutex::new(SyncEngine::new(
        SyncMode::Enabled,
        &master,
        "default",
        "laptop",
        LocalDirBackend::new(&sync_dir)?,
    )?));
    let engine_b = Arc::new(Mutex::new(SyncEngine::new(
        SyncMode::Enabled,
        &master,
        "default",
        "desktop",
        LocalDirBackend::new(&sync_dir)?,
    )?));

    engine_a
        .lock()
        .map_err(|_| "engine_a lock poisoned")?
        .add_bookmark("https://scheduled.example", 10)?;
    engine_b
        .lock()
        .map_err(|_| "engine_b lock poisoned")?
        .set_setting("sync_mode", "background", 11)?;

    let cfg = SyncSchedulerConfig::new("default")
        .with_interval(Duration::from_millis(20))
        .with_backoff(Duration::from_millis(10), Duration::from_millis(50));
    let sched_a = SyncScheduler::new(cfg.clone(), Arc::clone(&engine_a))?;
    let sched_b = SyncScheduler::new(cfg, Arc::clone(&engine_b))?;

    let (tx_a, rx_a) = tokio::sync::watch::channel(false);
    let (tx_b, rx_b) = tokio::sync::watch::channel(false);
    let task_a = sched_a.spawn(rx_a);
    let task_b = sched_b.spawn(rx_b);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let a_has = engine_a
            .lock()
            .map_err(|_| "engine_a lock poisoned")?
            .state()
            .settings
            .get("sync_mode")
            .is_some();
        let b_has = engine_b
            .lock()
            .map_err(|_| "engine_b lock poisoned")?
            .state()
            .bookmarks
            .contains(&"https://scheduled.example".to_owned());
        if a_has && b_has {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "scheduler did not converge within deadline"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let _ = tx_a.send(true);
    let _ = tx_b.send(true);
    let report_a = tokio::time::timeout(Duration::from_secs(2), task_a).await??;
    let report_b = tokio::time::timeout(Duration::from_secs(2), task_b).await??;

    assert!(report_a.cycle_count >= 1);
    assert!(report_b.cycle_count >= 1);
    assert!(report_a.pushed_deltas >= 1);
    assert!(report_b.pushed_deltas >= 1);
    assert!(report_a.pulled_deltas >= 1);
    assert!(report_b.pulled_deltas >= 1);
    assert!(report_a.last_error.is_none());
    assert!(report_b.last_error.is_none());

    let _ = fs::remove_dir_all(&sync_dir);
    Ok(())
}
