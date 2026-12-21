//! Consolidated integration tests for `axp-browser-net`.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use std::net::IpAddr;

use axp_browser_net::{
    Cookie, CookieJar, CorsRequest, CorsResponseHeaders, FilterEngine, HstsStore, IpFilterPolicy,
    MAX_COOKIE_BYTES, MAX_COOKIES_PER_ORIGIN, MAX_TRANSFER_ID_BYTES, NetError, NetworkClient,
    NetworkClientConfig, NetworkRequest, PartitionedStorage, SingleFlight, SingleFlightKey,
    StorageQuotas, TransferBroker, TransferLimits, check_ip_allowed, evaluate_cors,
    is_public_suffix, parse_clear_site_data, resolve_and_filter_host, sanitize_filename,
    sanitize_redirect_headers, sha256_hex, validate_transfer_id,
};
use http::Method;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

fn unique_temp_dir(label: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let dir = std::env::temp_dir().join(format!("axp-net-{label}-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[test]
fn transfer_limits_and_filename_sanitization() -> Result<(), NetError> {
    let limits = TransferLimits::default();
    limits.check_upload_size(1024)?;
    assert!(matches!(
        limits.check_upload_size(limits.max_upload_bytes + 1),
        Err(NetError::TransferTooLarge { .. })
    ));

    let safe = sanitize_filename("/downloads/part-104.step")?;
    assert_eq!(safe, "part-104.step");
    assert_eq!(sha256_hex(b"").len(), 64);
    Ok(())
}

#[test]
fn b09_download_publishes_atomically_with_sha256() -> Result<(), Box<dyn std::error::Error>> {
    let dir = unique_temp_dir("dl-ok")?;
    let mut broker = TransferBroker::new(dir.clone(), TransferLimits::default())?;

    broker.begin_download("tx-1", "../../exports/report.csv")?;
    let n1 = broker.write_chunk("tx-1", b"hello ")?;
    let n2 = broker.write_chunk("tx-1", b"world")?;
    assert_eq!(n1, 6);
    assert_eq!(n2, 11);

    let receipt = broker.finish_download("tx-1")?;
    assert_eq!(receipt.transfer_id, "tx-1");
    assert_eq!(receipt.filename, "report.csv");
    assert_eq!(receipt.bytes, 11);
    assert_eq!(receipt.sha256_hex, sha256_hex(b"hello world"));
    assert_eq!(fs::read(&receipt.path)?, b"hello world");
    assert_eq!(fs::read_dir(broker.staging_dir())?.count(), 0);

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn b09_cancelled_download_leaves_zero_published_files() -> Result<(), Box<dyn std::error::Error>> {
    let dir = unique_temp_dir("dl-cancel")?;
    let mut broker = TransferBroker::new(dir.clone(), TransferLimits::default())?;

    broker.begin_download("tx-cancel", "secret.bin")?;
    broker.write_chunk("tx-cancel", b"partial-data")?;
    broker.cancel_download("tx-cancel")?;

    assert_eq!(fs::read_dir(broker.staging_dir())?.count(), 0);
    assert_eq!(fs::read_dir(broker.published_dir())?.count(), 0);
    assert!(matches!(
        broker.finish_download("tx-cancel"),
        Err(NetError::TransferNotFound { .. })
    ));

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn b09_download_rejects_oversize_chunk() -> Result<(), Box<dyn std::error::Error>> {
    let dir = unique_temp_dir("dl-cap")?;
    let limits = TransferLimits {
        max_upload_bytes: 16,
        max_download_bytes: 10,
    };
    let mut broker = TransferBroker::new(dir.clone(), limits)?;

    broker.begin_download("tx-big", "big.bin")?;
    broker.write_chunk("tx-big", b"12345")?;
    let err = broker.write_chunk("tx-big", b"678901");
    assert!(matches!(
        err,
        Err(NetError::TransferTooLarge {
            limit: 10,
            actual: 11
        })
    ));
    broker.cancel_download("tx-big")?;

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn b09_upload_rejects_traversal_and_oversize() -> Result<(), Box<dyn std::error::Error>> {
    let dir = unique_temp_dir("ul-safety")?;
    let limits = TransferLimits {
        max_upload_bytes: 8,
        max_download_bytes: 64,
    };
    let broker = TransferBroker::new(dir.join("broker"), limits)?;
    let upload_root = dir.join("uploads");
    fs::create_dir_all(&upload_root)?;

    let ok_path = upload_root.join("ok.txt");
    fs::write(&ok_path, b"12345678")?;
    let (mut file, receipt) = broker.open_approved_upload(&upload_root, Path::new("ok.txt"))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    assert_eq!(buf, b"12345678");
    assert_eq!(receipt.bytes, 8);
    assert_eq!(receipt.sha256_hex, sha256_hex(b"12345678"));

    let big_path = upload_root.join("big.txt");
    fs::write(&big_path, b"123456789")?;
    assert!(matches!(
        broker.open_approved_upload(&upload_root, Path::new("big.txt")),
        Err(NetError::TransferTooLarge {
            limit: 8,
            actual: 9
        })
    ));

    assert!(matches!(
        broker.open_approved_upload(&upload_root, Path::new("../ok.txt")),
        Err(NetError::PathTraversal { .. })
    ));
    assert!(matches!(
        broker.open_approved_upload(&upload_root, &ok_path),
        Err(NetError::PathTraversal { .. })
    ));

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[cfg(unix)]
#[test]
fn b09_upload_rejects_symlinks() -> Result<(), Box<dyn std::error::Error>> {
    let dir = unique_temp_dir("ul-symlink")?;
    let broker = TransferBroker::new(dir.join("broker"), TransferLimits::default())?;
    let upload_root = dir.join("uploads");
    fs::create_dir_all(&upload_root)?;

    let target = dir.join("outside.txt");
    fs::write(&target, b"outside")?;
    let link = upload_root.join("link.txt");
    std::os::unix::fs::symlink(&target, &link)?;

    assert!(matches!(
        broker.open_approved_upload(&upload_root, Path::new("link.txt")),
        Err(NetError::SymlinkRejected { .. })
    ));

    let real_sub = dir.join("real-sub");
    fs::create_dir_all(&real_sub)?;
    fs::write(real_sub.join("secret.txt"), b"secret")?;
    std::os::unix::fs::symlink(&real_sub, upload_root.join("dir-link"))?;
    assert!(matches!(
        broker.open_approved_upload(&upload_root, Path::new("dir-link/secret.txt")),
        Err(NetError::SymlinkRejected { .. })
    ));

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn b09_redirect_strips_sensitive_headers_cross_origin_only() {
    let mut same_origin = vec![
        ("Authorization".to_owned(), "Bearer tok".to_owned()),
        ("Cookie".to_owned(), "sid=abc".to_owned()),
        ("Accept".to_owned(), "application/json".to_owned()),
    ];
    let removed_same = sanitize_redirect_headers(
        "https://example.test",
        "HTTPS://EXAMPLE.TEST",
        &mut same_origin,
    );
    assert_eq!(removed_same, 0);
    assert_eq!(same_origin.len(), 3);

    let mut cross_origin = vec![
        ("Authorization".to_owned(), "Bearer tok".to_owned()),
        ("proxy-authorization".to_owned(), "Basic xyz".to_owned()),
        ("COOKIE".to_owned(), "sid=abc".to_owned()),
        ("X-Trace".to_owned(), "123".to_owned()),
    ];
    let removed_cross = sanitize_redirect_headers(
        "https://example.test",
        "https://other.test",
        &mut cross_origin,
    );
    assert_eq!(removed_cross, 3);
    assert_eq!(cross_origin, vec![("X-Trace".to_owned(), "123".to_owned())]);
}

#[test]
fn ssrf_blocks_all_denied_ipv4_and_ipv6_ranges() -> Result<(), Box<dyn std::error::Error>> {
    let denied = [
        "0.0.0.0",
        "0.1.2.3",
        "10.0.0.1",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.254",
        "192.0.0.1",
        "192.0.2.1",
        "192.168.1.1",
        "198.18.0.1",
        "198.19.255.254",
        "198.51.100.1",
        "203.0.113.1",
        "224.0.0.1",
        "240.0.0.1",
        "::",
        "::1",
        "::ffff:127.0.0.1",
        "::ffff:169.254.169.254",
        "64:ff9b::127.0.0.1",
        "100::1",
        "2001::1",
        "2001:db8::1",
        "2002::1",
        "fc00::1",
        "fd12:3456::1",
        "fe80::1",
        "ff00::1",
    ];
    for raw in denied {
        let ip: IpAddr = raw.parse()?;
        assert!(
            matches!(
                check_ip_allowed(ip, IpFilterPolicy::PublicOnly),
                Err(NetError::SsrfBlocked { .. })
            ),
            "expected PublicOnly to reject {raw}"
        );
    }

    assert!(check_ip_allowed("93.184.216.34".parse()?, IpFilterPolicy::PublicOnly).is_ok());
    assert!(
        check_ip_allowed(
            "2606:2800:220:1:248:1893:25c8:1946".parse()?,
            IpFilterPolicy::PublicOnly
        )
        .is_ok()
    );
    assert!(check_ip_allowed("127.0.0.1".parse()?, IpFilterPolicy::AllowLoopback).is_ok());
    assert!(check_ip_allowed("::1".parse()?, IpFilterPolicy::AllowLoopback).is_ok());
    assert!(check_ip_allowed("::ffff:127.0.0.1".parse()?, IpFilterPolicy::AllowLoopback).is_ok());
    assert!(matches!(
        check_ip_allowed("10.0.0.1".parse()?, IpFilterPolicy::AllowLoopback),
        Err(NetError::SsrfBlocked { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn ssrf_resolve_and_filter_host_enforces_policy() -> Result<(), Box<dyn std::error::Error>> {
    assert!(matches!(
        resolve_and_filter_host("127.0.0.1", 8080, IpFilterPolicy::PublicOnly).await,
        Err(NetError::SsrfBlocked { .. })
    ));
    let allowed = resolve_and_filter_host("127.0.0.1", 8080, IpFilterPolicy::AllowLoopback).await?;
    assert_eq!(allowed.len(), 1);
    assert_eq!(allowed[0].ip(), "127.0.0.1".parse::<IpAddr>()?);
    assert_eq!(allowed[0].port(), 8080);

    let public = resolve_and_filter_host("93.184.216.34", 443, IpFilterPolicy::PublicOnly).await?;
    assert_eq!(public.len(), 1);
    assert_eq!(public[0].port(), 443);
    Ok(())
}

#[test]
fn cors_rejects_wildcard_with_credentials_and_strips_set_cookie() {
    let same = CorsRequest {
        request_origin: "https://app.example".to_owned(),
        target_origin: "https://app.example".to_owned(),
        method: "GET".to_owned(),
        credentials_include: true,
        request_headers: vec![],
        is_preflight: true,
    };
    let same_decision = evaluate_cors(&same, &CorsResponseHeaders::default());
    assert!(same_decision.allowed);
    assert!(!same_decision.strip_set_cookie);

    let cred_req = CorsRequest {
        request_origin: "https://app.example".to_owned(),
        target_origin: "https://api.example".to_owned(),
        method: "GET".to_owned(),
        credentials_include: true,
        request_headers: vec!["x-custom".to_owned()],
        is_preflight: true,
    };

    let wildcard_origin = CorsResponseHeaders {
        allow_origin: Some("*".to_owned()),
        allow_credentials: true,
        allow_methods: vec!["GET".to_owned()],
        allow_headers: vec!["x-custom".to_owned()],
        vary: vec![],
    };
    let d1 = evaluate_cors(&cred_req, &wildcard_origin);
    assert!(!d1.allowed);
    assert!(d1.strip_set_cookie);

    let wildcard_methods = CorsResponseHeaders {
        allow_origin: Some("https://app.example".to_owned()),
        allow_credentials: true,
        allow_methods: vec!["*".to_owned()],
        allow_headers: vec!["x-custom".to_owned()],
        vary: vec![],
    };
    let d2 = evaluate_cors(&cred_req, &wildcard_methods);
    assert!(!d2.allowed);
    assert!(d2.strip_set_cookie);

    let exact_cred = CorsResponseHeaders {
        allow_origin: Some("https://app.example".to_owned()),
        allow_credentials: true,
        allow_methods: vec!["GET".to_owned()],
        allow_headers: vec!["X-Custom".to_owned()],
        vary: vec!["Origin".to_owned()],
    };
    let d3 = evaluate_cors(&cred_req, &exact_cred);
    assert!(d3.allowed);
    assert!(!d3.strip_set_cookie);

    let anon_req = CorsRequest {
        credentials_include: false,
        ..cred_req
    };
    let d4 = evaluate_cors(&anon_req, &wildcard_origin);
    assert!(d4.allowed);
    assert!(!d4.strip_set_cookie);
}

#[test]
fn cors_exempts_safelisted_headers_and_handles_non_preflight_actual_responses() {
    let preflight_safelisted = CorsRequest {
        request_origin: "https://app.example".to_owned(),
        target_origin: "https://api.example".to_owned(),
        method: "POST".to_owned(),
        credentials_include: false,
        request_headers: vec![
            "Accept".to_owned(),
            "Accept-Language".to_owned(),
            "Content-Language".to_owned(),
            "Content-Type".to_owned(),
        ],
        is_preflight: true,
    };
    let resp_no_allow_headers = CorsResponseHeaders {
        allow_origin: Some("*".to_owned()),
        allow_credentials: false,
        allow_methods: vec!["POST".to_owned()],
        allow_headers: vec![],
        vary: vec![],
    };
    let safelist_decision = evaluate_cors(&preflight_safelisted, &resp_no_allow_headers);
    assert!(safelist_decision.allowed);
    assert!(!safelist_decision.strip_set_cookie);

    let actual_req = CorsRequest {
        request_origin: "https://app.example".to_owned(),
        target_origin: "https://api.example".to_owned(),
        method: "DELETE".to_owned(),
        credentials_include: true,
        request_headers: vec!["x-custom".to_owned()],
        is_preflight: false,
    };
    let actual_resp = CorsResponseHeaders {
        allow_origin: Some("https://app.example".to_owned()),
        allow_credentials: true,
        allow_methods: vec![],
        allow_headers: vec![],
        vary: vec!["Origin".to_owned()],
    };
    let actual_decision = evaluate_cors(&actual_req, &actual_resp);
    assert!(actual_decision.allowed);
    assert!(!actual_decision.strip_set_cookie);
}

#[test]
fn cookies_reject_crlf_psl_and_insecure_prefixes() -> Result<(), NetError> {
    let mut jar = CookieJar::new();

    assert!(is_public_suffix("com"));
    assert!(is_public_suffix(".co.uk"));
    assert!(!is_public_suffix("example.com"));

    assert!(matches!(
        jar.set_cookie(
            "p1",
            "a.example",
            "https://a.example",
            Cookie::new("bad\r\n", "v")
        ),
        Err(NetError::InvalidCookie { .. })
    ));
    assert!(matches!(
        jar.set_cookie(
            "p1",
            "a.example",
            "https://a.example",
            Cookie::new("k", "v\x00x")
        ),
        Err(NetError::InvalidCookie { .. })
    ));

    let mut super_com = Cookie::new("sid", "1");
    super_com.domain = Some("com".to_owned());
    assert!(matches!(
        jar.set_cookie("p1", "a.example", "https://a.example", super_com),
        Err(NetError::InvalidCookie { .. })
    ));

    let mut super_couk = Cookie::new("sid", "1");
    super_couk.domain = Some(".co.uk".to_owned());
    assert!(matches!(
        jar.set_cookie(
            "p1",
            "a.example.co.uk",
            "https://a.example.co.uk",
            super_couk
        ),
        Err(NetError::InvalidCookie { .. })
    ));

    let mut sec_cookie = Cookie::new("__Secure-sid", "abc");
    sec_cookie.secure = true;
    assert!(matches!(
        jar.set_cookie("p1", "a.example", "http://a.example", sec_cookie.clone()),
        Err(NetError::InvalidCookie { .. })
    ));
    jar.set_cookie("p1", "a.example", "https://a.example", sec_cookie)?;

    let mut host_cookie = Cookie::new("__Host-id", "xyz");
    host_cookie.secure = true;
    assert!(matches!(
        jar.set_cookie("p1", "a.example", "http://a.example", host_cookie.clone()),
        Err(NetError::InvalidCookie { .. })
    ));
    let mut host_bad_path = host_cookie.clone();
    host_bad_path.path = "/app".to_owned();
    assert!(matches!(
        jar.set_cookie("p1", "a.example", "https://a.example", host_bad_path),
        Err(NetError::InvalidCookie { .. })
    ));
    let mut host_with_domain = host_cookie.clone();
    host_with_domain.domain = Some("a.example".to_owned());
    assert!(matches!(
        jar.set_cookie("p1", "a.example", "https://a.example", host_with_domain),
        Err(NetError::InvalidCookie { .. })
    ));
    jar.set_cookie("p1", "a.example", "https://a.example", host_cookie)?;
    assert_eq!(
        jar.cookies_for("p1", "a.example", "https://a.example")
            .len(),
        2
    );
    Ok(())
}

#[test]
fn cookies_enforce_size_cap_and_top_site_partitioning() -> Result<(), NetError> {
    let mut jar = CookieJar::new();
    jar.set_cookie(
        "p1",
        "a.example",
        "https://a.example",
        Cookie::new("sid", "1"),
    )?;

    let oversize = Cookie::new("k", "a".repeat(MAX_COOKIE_BYTES));
    assert!(matches!(
        jar.set_cookie("p1", "a.example", "https://a.example", oversize),
        Err(NetError::InvalidCookie { .. })
    ));

    assert!(
        jar.cookies_for("p1", "b.example", "https://a.example")
            .is_empty()
    );
    assert_eq!(
        jar.cookies_for("p1", "a.example", "https://a.example")
            .len(),
        1
    );

    let mut cap_jar = CookieJar::new();
    for i in 0..MAX_COOKIES_PER_ORIGIN {
        cap_jar.set_cookie(
            "p1",
            "cap.example",
            "https://cap.example",
            Cookie::new(format!("c{i}"), "v"),
        )?;
    }
    assert!(matches!(
        cap_jar.set_cookie(
            "p1",
            "cap.example",
            "https://cap.example",
            Cookie::new("overflow", "v")
        ),
        Err(NetError::InvalidCookie { .. })
    ));
    Ok(())
}

#[test]
fn partitioned_storage_persists_and_enforces_quotas() -> Result<(), Box<dyn std::error::Error>> {
    let dir = unique_temp_dir("storage-redb")?;
    let db_path = dir.join("storage.redb");
    let quotas = StorageQuotas {
        max_origin_bytes: 16,
        max_top_site_bytes: 24,
        max_profile_bytes: 32,
    };

    {
        let store = PartitionedStorage::open_with_quotas(&db_path, quotas)?;
        store.set("site-a.example", "https://o1.example", "k1", b"1234567890")?;
        assert_eq!(
            store.origin_bytes("site-a.example", "https://o1.example")?,
            12
        );

        // Origin quota (12 + 5 = 17 > 16)
        assert!(matches!(
            store.set("site-a.example", "https://o1.example", "k2", b"123"),
            Err(NetError::QuotaExceeded { scope, .. }) if scope == "origin"
        ));

        // Top-site quota (12 + 13 = 25 > 24)
        assert!(matches!(
            store.set("site-a.example", "https://o2.example", "k1", b"12345678901"),
            Err(NetError::QuotaExceeded { scope, .. }) if scope == "top_site"
        ));
        store.set("site-a.example", "https://o2.example", "k1", b"1234567890")?;
        assert_eq!(store.top_site_bytes("site-a.example")?, 24);

        // Profile quota (24 + 9 = 33 > 32)
        assert!(matches!(
            store.set("site-b.example", "https://o3.example", "k1", b"1234567"),
            Err(NetError::QuotaExceeded { scope, .. }) if scope == "profile"
        ));
        store.set("site-b.example", "https://o3.example", "k1", b"123456")?;
        assert_eq!(store.profile_bytes()?, 32);
    }

    // Reopen and verify persistence + byte accounting + removal
    let reopened = PartitionedStorage::open_with_quotas(&db_path, quotas)?;
    assert_eq!(
        reopened.get("site-a.example", "https://o1.example", "k1")?,
        Some(b"1234567890".to_vec())
    );
    assert_eq!(reopened.profile_bytes()?, 32);
    assert!(reopened.remove("site-a.example", "https://o1.example", "k1")?);
    assert_eq!(
        reopened.origin_bytes("site-a.example", "https://o1.example")?,
        0
    );
    assert_eq!(reopened.profile_bytes()?, 20);

    reopened.set("site-empty.example", "https://empty.example", "", b"")?;
    assert!(reopened.remove("site-empty.example", "https://empty.example", "")?);
    assert!(!reopened.remove("site-empty.example", "https://empty.example", "")?);

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn cookies_enforce_domain_matching_and_trailing_dot_psl() -> Result<(), NetError> {
    let mut jar = CookieJar::new();
    assert!(is_public_suffix("com."));
    assert!(is_public_suffix(".co.uk."));

    let sec_insecure = Cookie::new("__Secure-sid", "abc");
    assert!(matches!(
        jar.set_cookie("p1", "a.example", "https://a.example", sec_insecure),
        Err(NetError::InvalidCookie { .. })
    ));

    let mut cross_domain = Cookie::new("sid", "1");
    cross_domain.domain = Some("other.example".to_owned());
    assert!(matches!(
        jar.set_cookie("p1", "a.example", "https://a.example", cross_domain),
        Err(NetError::InvalidCookie { .. })
    ));

    let mut label_boundary = Cookie::new("sid", "1");
    label_boundary.domain = Some("ample.com".to_owned());
    assert!(matches!(
        jar.set_cookie("p1", "example.com", "https://example.com", label_boundary),
        Err(NetError::InvalidCookie { .. })
    ));

    let mut valid_parent = Cookie::new("sid", "1");
    valid_parent.domain = Some(".example.com".to_owned());
    jar.set_cookie(
        "p1",
        "sub.example.com",
        "https://sub.example.com",
        valid_parent,
    )?;
    Ok(())
}

#[test]
fn cookies_reject_delimiters_and_expand_psl() {
    let mut jar = CookieJar::new();

    for bad_name in ["a;b", "a=b", "a b", "a\tb"] {
        assert!(matches!(
            jar.set_cookie(
                "p1",
                "a.example",
                "https://a.example",
                Cookie::new(bad_name, "v")
            ),
            Err(NetError::InvalidCookie { .. })
        ));
    }
    assert!(matches!(
        jar.set_cookie(
            "p1",
            "a.example",
            "https://a.example",
            Cookie::new("k", "v;injected=1")
        ),
        Err(NetError::InvalidCookie { .. })
    ));

    for suffix in [
        "github.io",
        "pages.dev",
        "vercel.app",
        "amazonaws.com",
        "co.in",
        "co.za",
        "co.kr",
        "com.hk",
        "com.tw",
        "xyz",
        "info",
        "me",
    ] {
        assert!(is_public_suffix(suffix), "expected PSL entry for {suffix}");
    }
}

#[test]
fn cookies_key_by_tuple_filter_header_and_strip_default_ports() -> Result<(), NetError> {
    let mut jar = CookieJar::new();

    let mut root_cookie = Cookie::new("sid", "root");
    root_cookie.path = "/".to_owned();
    let mut app_cookie = Cookie::new("sid", "app");
    app_cookie.path = "/app".to_owned();
    let mut sec_cookie = Cookie::new("sec", "only-https");
    sec_cookie.path = "/app".to_owned();
    sec_cookie.secure = true;

    jar.set_cookie(
        "p1",
        "https://a.example:443",
        "https://a.example:443",
        root_cookie,
    )?;
    jar.set_cookie("p1", "https://a.example", "https://a.example", app_cookie)?;
    jar.set_cookie("p1", "https://a.example", "https://a.example", sec_cookie)?;

    assert_eq!(
        jar.cookies_for("p1", "https://a.example", "https://a.example")
            .len(),
        3
    );

    let mut app_overwrite = Cookie::new("sid", "app-v2");
    app_overwrite.path = "/app".to_owned();
    jar.set_cookie(
        "p1",
        "https://a.example",
        "https://a.example",
        app_overwrite,
    )?;
    assert_eq!(
        jar.cookies_for("p1", "https://a.example", "https://a.example")
            .len(),
        3
    );

    let https_app = jar.cookie_header(
        "p1",
        "https://a.example",
        "https://a.example",
        "/app/x",
        true,
    );
    assert_eq!(
        https_app.as_deref(),
        Some("sid=root; sid=app-v2; sec=only-https")
    );

    let http_app = jar.cookie_header(
        "p1",
        "https://a.example",
        "https://a.example",
        "/app/x",
        false,
    );
    assert_eq!(http_app.as_deref(), Some("sid=root; sid=app-v2"));

    let prefix_miss = jar.cookie_header(
        "p1",
        "https://a.example",
        "https://a.example",
        "/application",
        true,
    );
    assert_eq!(prefix_miss.as_deref(), Some("sid=root"));

    jar.set_cookie(
        "p1",
        "http://plain.example:80",
        "http://plain.example:80",
        Cookie::new("plain", "1"),
    )?;
    assert_eq!(
        jar.cookie_header(
            "p1",
            "http://plain.example",
            "http://plain.example",
            "/",
            false
        )
        .as_deref(),
        Some("plain=1")
    );
    Ok(())
}

#[test]
fn broker_rejects_long_transfer_id_and_target_collision() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = unique_temp_dir("broker-hardening")?;
    let mut broker = TransferBroker::new(dir.clone(), TransferLimits::default())?;

    let too_long = "a".repeat(MAX_TRANSFER_ID_BYTES + 1);
    assert!(matches!(
        validate_transfer_id(&too_long),
        Err(NetError::PathTraversal { .. })
    ));
    assert!(matches!(
        broker.begin_download(&too_long, "file.bin"),
        Err(NetError::PathTraversal { .. })
    ));

    broker.begin_download("tx-dup", "report.csv")?;
    broker.write_chunk("tx-dup", b"first")?;
    let first = broker.finish_download("tx-dup")?;
    assert_eq!(fs::read(&first.path)?, b"first");

    broker.begin_download("tx-dup", "report.csv")?;
    broker.write_chunk("tx-dup", b"second")?;
    let err = broker.finish_download("tx-dup");
    assert!(matches!(err, Err(NetError::TargetExists { .. })));
    assert_eq!(fs::read(&first.path)?, b"first");
    assert_eq!(fs::read_dir(broker.staging_dir())?.count(), 0);

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

async fn read_http_request_head(stream: &mut tokio::net::TcpStream) -> std::io::Result<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= 16 * 1024 {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[tokio::test]
async fn network_client_public_only_rejects_loopback_before_dialing()
-> Result<(), Box<dyn std::error::Error>> {
    let hits = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let hits_srv = Arc::clone(&hits);
    let srv = tokio::spawn(async move {
        while let Ok((_stream, _)) = listener.accept().await {
            hits_srv.fetch_add(1, Ordering::SeqCst);
        }
    });

    let client = NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::PublicOnly,
        ..NetworkClientConfig::default()
    })?;

    assert!(matches!(
        client.get(&format!("http://{addr}/")).await,
        Err(NetError::SsrfBlocked { .. })
    ));
    assert!(matches!(
        client.get(&format!("http://[::1]:{}/", addr.port())).await,
        Err(NetError::SsrfBlocked { .. })
    ));
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn network_client_redirect_strips_sensitive_headers_and_enforces_limits()
-> Result<(), Box<dyn std::error::Error>> {
    let target_listener = TcpListener::bind("127.0.0.1:0").await?;
    let target_addr = target_listener.local_addr()?;
    let captured_head = Arc::new(tokio::sync::Mutex::new(String::new()));
    let captured_srv = Arc::clone(&captured_head);
    let target_srv = tokio::spawn(async move {
        if let Ok((mut stream, _)) = target_listener.accept().await {
            if let Ok(head) = read_http_request_head(&mut stream).await {
                *captured_srv.lock().await = head;
            }
            let body = b"redirect-ok";
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.write_all(body).await;
        }
    });

    let redir_listener = TcpListener::bind("127.0.0.1:0").await?;
    let redir_addr = redir_listener.local_addr()?;
    let redir_srv = tokio::spawn(async move {
        if let Ok((mut stream, _)) = redir_listener.accept().await {
            let _ = read_http_request_head(&mut stream).await;
            let resp = format!(
                "HTTP/1.1 303 See Other\r\nlocation: http://{target_addr}/final\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let client = NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::AllowLoopback,
        max_redirects: 3,
        max_body_bytes: 64,
        ..NetworkClientConfig::default()
    })?;
    let resp = client
        .send(NetworkRequest {
            method: Method::POST,
            url: format!("http://{redir_addr}/start"),
            headers: vec![
                ("Authorization".to_owned(), "Bearer secret".to_owned()),
                ("Cookie".to_owned(), "sid=abc".to_owned()),
                ("X-Keep".to_owned(), "yes".to_owned()),
            ],
            body: Some(b"payload".to_vec()),
            max_body_bytes: None,
            cookie_context: None,
            cors_request_origin: None,
        })
        .await?;

    assert_eq!(resp.status, 200);
    assert_eq!(resp.redirects_followed, 1);
    assert_eq!(resp.final_url, format!("http://{target_addr}/final"));
    assert_eq!(resp.body, b"redirect-ok");

    let head_lower = captured_head.lock().await.to_ascii_lowercase();
    assert!(head_lower.starts_with("get /final "));
    assert!(!head_lower.contains("authorization:"));
    assert!(!head_lower.contains("cookie:"));
    assert!(head_lower.contains("x-keep: yes"));

    target_srv.abort();
    redir_srv.abort();
    Ok(())
}

#[tokio::test]
async fn network_client_enforces_max_redirects_and_max_body_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    let loop_listener = TcpListener::bind("127.0.0.1:0").await?;
    let loop_addr = loop_listener.local_addr()?;
    let loop_srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = loop_listener.accept().await {
            let _ = read_http_request_head(&mut stream).await;
            let resp = "HTTP/1.1 302 Found\r\nlocation: /again\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let big_listener = TcpListener::bind("127.0.0.1:0").await?;
    let big_addr = big_listener.local_addr()?;
    let big_srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = big_listener.accept().await {
            let _ = read_http_request_head(&mut stream).await;
            let body = b"0123456789abcdef";
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.write_all(body).await;
        }
    });

    let client = NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::AllowLoopback,
        max_redirects: 2,
        max_body_bytes: 8,
        ..NetworkClientConfig::default()
    })?;

    assert!(matches!(
        client.get(&format!("http://{loop_addr}/start")).await,
        Err(NetError::Http(msg)) if msg.contains("redirect limit")
    ));
    assert!(matches!(
        client.get(&format!("http://{big_addr}/big")).await,
        Err(NetError::ResponseTooLarge { limit: 8 })
    ));

    loop_srv.abort();
    big_srv.abort();
    Ok(())
}

#[tokio::test]
async fn singleflight_deduplicates_concurrent_fetches_and_cleans_up()
-> Result<(), Box<dyn std::error::Error>> {
    let flight = Arc::new(SingleFlight::<String>::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(Notify::new());
    let started = Arc::new(Notify::new());

    let mut handles = Vec::with_capacity(8);
    for _ in 0..8 {
        let flight = Arc::clone(&flight);
        let calls = Arc::clone(&calls);
        let gate = Arc::clone(&gate);
        let started = Arc::clone(&started);
        handles.push(tokio::spawn(async move {
            flight
                .do_fetch(
                    "profile-1",
                    "https://example.test",
                    "https://example.test/data",
                    || async {
                        let n = calls.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            started.notify_one();
                        }
                        gate.notified().await;
                        Ok("shared-body".to_owned())
                    },
                )
                .await
        }));
    }

    started.notified().await;
    tokio::task::yield_now().await;
    assert_eq!(flight.in_flight_count(), 1);
    gate.notify_one();

    let mut values = Vec::with_capacity(handles.len());
    for handle in handles {
        let value = handle.await??;
        assert_eq!(value.as_str(), "shared-body");
        values.push(value);
    }
    for value in &values[1..] {
        assert!(Arc::ptr_eq(&values[0], value));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(flight.in_flight_count(), 0);

    let second = flight
        .do_fetch(
            "profile-1",
            "https://example.test",
            "https://example.test/data",
            || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok("fresh-body".to_owned())
            },
        )
        .await?;
    assert_eq!(second.as_str(), "fresh-body");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(flight.in_flight_count(), 0);
    Ok(())
}

#[tokio::test]
async fn network_client_attaches_cookies_from_cookie_jar() -> Result<(), Box<dyn std::error::Error>>
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let captured = Arc::new(tokio::sync::Mutex::new(String::new()));
    let captured_srv = Arc::clone(&captured);
    let srv = tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            if let Ok(head) = read_http_request_head(&mut stream).await {
                *captured_srv.lock().await = head;
            }
            let resp = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok";
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let origin = format!("http://{addr}");
    let mut jar = CookieJar::new();
    let mut app_cookie = Cookie::new("sid", "abc");
    app_cookie.path = "/app".to_owned();
    let mut other_cookie = Cookie::new("other", "skip");
    other_cookie.path = "/other".to_owned();
    jar.set_cookie("p1", &origin, &origin, app_cookie)?;
    jar.set_cookie("p1", &origin, &origin, other_cookie)?;

    let client = NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::AllowLoopback,
        ..NetworkClientConfig::default()
    })?
    .with_cookie_jar(Arc::new(Mutex::new(jar)));

    let mut req = NetworkRequest::get(format!("{origin}/app/page"));
    req.cookie_context = Some(("p1".to_owned(), origin));
    let resp = client.send(req).await?;
    assert_eq!(resp.status, 200);

    let head_lower = captured.lock().await.to_ascii_lowercase();
    assert!(head_lower.contains("cookie: sid=abc"));
    assert!(!head_lower.contains("other=skip"));

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn network_client_strips_set_cookie_on_cors_denial() -> Result<(), Box<dyn std::error::Error>>
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let head = read_http_request_head(&mut stream)
                .await
                .unwrap_or_default();
            let resp = if head.starts_with("GET /allowed ") {
                "HTTP/1.1 200 OK\r\naccess-control-allow-origin: https://app.example\r\nset-cookie: ok=1\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"
            } else {
                "HTTP/1.1 200 OK\r\nset-cookie: secret=1\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"
            };
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let client = NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::AllowLoopback,
        ..NetworkClientConfig::default()
    })?;

    let mut denied_req = NetworkRequest::get(format!("http://{addr}/denied"));
    denied_req.cors_request_origin = Some("https://app.example".to_owned());
    let denied_resp = client.send(denied_req).await?;
    assert!(
        !denied_resp
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
    );

    let mut allowed_req = NetworkRequest::get(format!("http://{addr}/allowed"));
    allowed_req.cors_request_origin = Some("https://app.example".to_owned());
    let allowed_resp = client.send(allowed_req).await?;
    assert!(
        allowed_resp
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("set-cookie") && v == "ok=1")
    );

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn network_client_send_deduped_get_deduplicates_concurrent_fetches()
-> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let hits = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(Notify::new());
    let started = Arc::new(Notify::new());
    let hits_srv = Arc::clone(&hits);
    let gate_srv = Arc::clone(&gate);
    let started_srv = Arc::clone(&started);
    let srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let n = hits_srv.fetch_add(1, Ordering::SeqCst);
            let _ = read_http_request_head(&mut stream).await;
            if n == 0 {
                started_srv.notify_one();
                gate_srv.notified().await;
            }
            let resp = "HTTP/1.1 200 OK\r\ncontent-length: 6\r\nconnection: close\r\n\r\nshared";
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let client = Arc::new(NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::AllowLoopback,
        ..NetworkClientConfig::default()
    })?);
    let url = format!("http://{addr}/doc");
    let origin = format!("http://{addr}");

    let mut handles = Vec::with_capacity(4);
    for _ in 0..4 {
        let client = Arc::clone(&client);
        let key = SingleFlightKey::new("default", &origin, &url);
        let req = NetworkRequest::get(&url);
        handles.push(tokio::spawn(async move {
            client.send_deduped_get(key, req).await
        }));
    }

    started.notified().await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    gate.notify_one();

    let mut responses = Vec::with_capacity(handles.len());
    for handle in handles {
        let resp = handle.await??;
        assert_eq!(resp.body, b"shared");
        responses.push(resp);
    }
    for resp in &responses[1..] {
        assert!(Arc::ptr_eq(&responses[0], resp));
    }
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn network_client_stores_set_cookie_and_respects_cors_denial()
-> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let captured_profile = Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));
    let captured_srv = Arc::clone(&captured_profile);
    let srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let head = read_http_request_head(&mut stream)
                .await
                .unwrap_or_default();
            let resp = if head.starts_with("GET /login ") {
                "HTTP/1.1 200 OK\r\nset-cookie: sid=live123; Path=/; HttpOnly\r\nset-cookie: =malformed\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"
            } else if head.starts_with("GET /cors-denied ") {
                "HTTP/1.1 200 OK\r\nset-cookie: leaked=nope; Path=/\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"
            } else {
                captured_srv.lock().await.push(head);
                "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"
            };
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let origin = format!("http://{addr}");
    let jar = Arc::new(Mutex::new(CookieJar::new()));
    let client = NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::AllowLoopback,
        ..NetworkClientConfig::default()
    })?
    .with_cookie_jar(Arc::clone(&jar));

    let mut login_req = NetworkRequest::get(format!("{origin}/login"));
    login_req.cookie_context = Some(("default".to_owned(), origin.clone()));
    let login_resp = client.send(login_req).await?;
    assert_eq!(login_resp.status, 200);
    {
        let guard = jar
            .lock()
            .map_err(|_| "cookie jar mutex poisoned".to_owned())?;
        let stored = guard.cookies_for("default", &origin, &origin);
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].name, "sid");
        assert_eq!(stored[0].value, "live123");
        assert!(stored[0].http_only);
    }

    let mut profile_req = NetworkRequest::get(format!("{origin}/profile"));
    profile_req.cookie_context = Some(("default".to_owned(), origin.clone()));
    let profile_resp = client.send(profile_req).await?;
    assert_eq!(profile_resp.status, 200);

    let mut denied_req = NetworkRequest::get(format!("{origin}/cors-denied"));
    denied_req.cookie_context = Some(("default".to_owned(), origin.clone()));
    denied_req.cors_request_origin = Some("https://other.example".to_owned());
    let denied_resp = client.send(denied_req).await?;
    assert_eq!(denied_resp.status, 200);
    assert!(
        !denied_resp
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
    );
    {
        let guard = jar
            .lock()
            .map_err(|_| "cookie jar mutex poisoned".to_owned())?;
        let stored = guard.cookies_for("default", &origin, &origin);
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].name, "sid");
    }

    let mut profile_req2 = NetworkRequest::get(format!("{origin}/profile"));
    profile_req2.cookie_context = Some(("default".to_owned(), origin));
    let profile_resp2 = client.send(profile_req2).await?;
    assert_eq!(profile_resp2.status, 200);

    let heads = captured_profile.lock().await;
    assert_eq!(heads.len(), 2);
    let first = heads[0].to_ascii_lowercase();
    assert!(first.contains("cookie: sid=live123"));
    let second = heads[1].to_ascii_lowercase();
    assert!(second.contains("cookie: sid=live123"));
    assert!(!second.contains("leaked=nope"));

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn network_client_blocks_filter_rule_before_tcp_dial()
-> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let accepted = Arc::new(AtomicUsize::new(0));
    let accepted_srv = Arc::clone(&accepted);
    let srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            accepted_srv.fetch_add(1, Ordering::SeqCst);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                .await;
        }
    });

    let engine = Arc::new(FilterEngine::from_easylist("/blocked-tracker.js"));
    let client = NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::AllowLoopback,
        ..NetworkClientConfig::default()
    })?
    .with_filter_engine(engine);

    let err = client
        .get(&format!("http://{addr}/blocked-tracker.js"))
        .await;
    assert!(matches!(err, Err(NetError::BlockedByFilter { .. })));
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(accepted.load(Ordering::SeqCst), 0);

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn network_client_strips_tracking_params_on_initial_and_redirect_hops()
-> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let seen = Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));
    let seen_srv = Arc::clone(&seen);
    let srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let head = read_http_request_head(&mut stream)
                .await
                .unwrap_or_default();
            let first_line = head.lines().next().unwrap_or_default().to_owned();
            seen_srv.lock().await.push(first_line.clone());
            let resp = if first_line.starts_with("GET /start?") {
                format!(
                    "HTTP/1.1 302 Found\r\nlocation: http://{addr}/final?utm_campaign=hop&fbclid=xyz&keep=2\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                )
            } else {
                "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok".to_owned()
            };
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let client = NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::AllowLoopback,
        ..NetworkClientConfig::default()
    })?;

    let resp = client
        .get(&format!(
            "http://{addr}/start?utm_source=test&gclid=123&a=1"
        ))
        .await?;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.final_url, format!("http://{addr}/final?keep=2"));

    let requests = seen.lock().await;
    assert_eq!(requests.len(), 2);
    assert!(requests[0].starts_with("GET /start?a=1 "));
    assert!(requests[1].starts_with("GET /final?keep=2 "));

    srv.abort();
    Ok(())
}

#[test]
fn hsts_store_upgrades_http_to_https_before_dial() -> Result<(), Box<dyn std::error::Error>> {
    let mut store = HstsStore::in_memory();
    store.record_header("secure.example", "max-age=86400; includeSubDomains")?;
    let mut target = url::Url::parse("http://sub.secure.example:80/login?next=/home")?;
    assert!(store.upgrade_if_required(&mut target));
    assert_eq!(
        target.as_str(),
        "https://sub.secure.example/login?next=/home"
    );

    let mut loopback = url::Url::parse("http://127.0.0.1:8080/health")?;
    assert!(!store.upgrade_if_required(&mut loopback));
    assert_eq!(loopback.scheme(), "http");
    Ok(())
}

#[tokio::test]
async fn network_client_ignores_clear_site_data_on_plain_http_and_clear_origin_works()
-> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let _ = read_http_request_head(&mut stream).await;
            let resp = "HTTP/1.1 200 OK\r\nclear-site-data: \"cookies\", \"storage\"\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok";
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let origin = format!("http://{addr}");
    let jar = Arc::new(Mutex::new(CookieJar::new()));
    {
        let mut guard = jar
            .lock()
            .map_err(|_| "cookie jar mutex poisoned".to_owned())?;
        guard.set_cookie("p1", &origin, &origin, Cookie::new("sid", "keepme"))?;
    }

    let client = NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::AllowLoopback,
        ..NetworkClientConfig::default()
    })?
    .with_cookie_jar(Arc::clone(&jar));

    let mut req = NetworkRequest::get(format!("{origin}/logout"));
    req.cookie_context = Some(("p1".to_owned(), origin.clone()));
    let resp = client.send(req).await?;
    assert_eq!(resp.status, 200);
    // Plain HTTP must ignore Clear-Site-Data.
    assert!(resp.clear_site_data.is_none());

    {
        let mut guard = jar
            .lock()
            .map_err(|_| "cookie jar mutex poisoned".to_owned())?;
        assert_eq!(guard.cookies_for("p1", &origin, &origin).len(), 1);
        let parsed = parse_clear_site_data(r#""cookies""#);
        assert!(parsed.cookies);
        let cleared = guard.clear_origin("p1", &origin)?;
        assert_eq!(cleared, 1);
        assert!(guard.cookies_for("p1", &origin, &origin).is_empty());
    }

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn network_client_http_cache_fresh_hit_and_304_revalidation()
-> Result<(), Box<dyn std::error::Error>> {
    use axp_browser_net::HttpCache;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let hits = Arc::new(AtomicUsize::new(0));
    let saw_inm = Arc::new(AtomicUsize::new(0));
    let hits_srv = Arc::clone(&hits);
    let inm_srv = Arc::clone(&saw_inm);

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let origin = format!("http://127.0.0.1:{}", addr.port());

    let srv = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let count = hits_srv.fetch_add(1, Ordering::SeqCst) + 1;
            let resp = if req.contains("/fresh") {
                "HTTP/1.1 200 OK\r\nCache-Control: max-age=120\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello"
            } else if req.to_ascii_lowercase().contains("if-none-match: \"v1\"") {
                inm_srv.fetch_add(1, Ordering::SeqCst);
                "HTTP/1.1 304 Not Modified\r\nCache-Control: max-age=60\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n"
            } else if count >= 2 {
                "HTTP/1.1 200 OK\r\nCache-Control: no-cache\r\nETag: \"v1\"\r\nContent-Length: 7\r\nConnection: close\r\n\r\nupdated"
            } else {
                "HTTP/1.1 200 OK\r\nCache-Control: no-cache\r\nETag: \"v1\"\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbody"
            };
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let cache = Arc::new(Mutex::new(HttpCache::in_memory(1024 * 1024)?));
    let client = NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::AllowLoopback,
        ..NetworkClientConfig::default()
    })?
    .with_http_cache(Arc::clone(&cache));

    let mut req1 = NetworkRequest::get(format!("{origin}/fresh"));
    req1.cookie_context = Some(("p1".to_owned(), origin.clone()));
    let r1 = client.send(req1.clone()).await?;
    assert_eq!(r1.body, b"hello");
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    let r2 = client.send(req1).await?;
    assert_eq!(r2.body, b"hello");
    // Fresh hit must not dial the server a second time.
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Different top_site must miss the double-keyed cache and hit the server.
    let mut req_other_site = NetworkRequest::get(format!("{origin}/fresh"));
    req_other_site.cookie_context = Some(("p1".to_owned(), "https://other.test".to_owned()));
    let r_other = client.send(req_other_site).await?;
    assert_eq!(r_other.body, b"hello");
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    // Revalidation flow with no-cache + ETag -> 304 Not Modified returns cached body.
    let mut reval_req = NetworkRequest::get(format!("{origin}/reval"));
    reval_req.cookie_context = Some(("p1".to_owned(), origin.clone()));
    let rv1 = client.send(reval_req.clone()).await?;
    assert_eq!(rv1.status, 200);
    assert_eq!(rv1.body, b"updated");

    let rv2 = client.send(reval_req).await?;
    assert_eq!(rv2.status, 200);
    assert_eq!(rv2.body, b"updated");
    assert_eq!(saw_inm.load(Ordering::SeqCst), 1);

    srv.abort();
    Ok(())
}

#[test]
fn http_cache_disk_double_key_and_indexed_db_persistent_roundtrip()
-> Result<(), Box<dyn std::error::Error>> {
    use axp_browser_net::{CacheLookup, HttpCache, HttpCacheKey, IndexedDbStore};

    let dir = unique_temp_dir("axp-net-u6b-persist")?;
    let cache_dir = dir.join("cache");
    let key_a = HttpCacheKey::new("p1", "https://site-a.test", "https://cdn.test/lib.js");
    let key_b = HttpCacheKey::new("p1", "https://site-b.test", "https://cdn.test/lib.js");
    let hdrs = vec![("cache-control".to_owned(), "max-age=300".to_owned())];
    {
        let mut cache = HttpCache::open(&cache_dir, 4096)?;
        assert!(cache.store(&key_a, "https://cdn.test:443", &[], 200, &hdrs, b"aaa", 10)?);
        assert!(matches!(cache.lookup(&key_b, &[], 11)?, CacheLookup::Miss));
    }
    {
        let mut cache = HttpCache::open(&cache_dir, 4096)?;
        match cache.lookup(&key_a, &[], 20)? {
            CacheLookup::Fresh(resp) => assert_eq!(resp.body, b"aaa"),
            other => return Err(format!("expected fresh disk hit, got {other:?}").into()),
        }
        assert_eq!(cache.clear_origin("p1", "https://cdn.test:443")?, 1);
        assert!(matches!(cache.lookup(&key_a, &[], 21)?, CacheLookup::Miss));
    }

    let idb_path = dir.join("webstorage.redb");
    {
        let storage = PartitionedStorage::open(&idb_path)?;
        let idb = IndexedDbStore::open(&storage)?;
        idb.open_db("p1", "https://site-a.test", "https://site-a.test", "app", 1)?;
        idb.put(
            "p1",
            "https://site-a.test",
            "https://site-a.test",
            "app",
            "notes",
            "n1",
            b"persisted",
        )?;
    }
    {
        let storage = PartitionedStorage::open(&idb_path)?;
        let idb = IndexedDbStore::open(&storage)?;
        assert_eq!(
            idb.get(
                "p1",
                "https://site-a.test",
                "https://site-a.test",
                "app",
                "notes",
                "n1",
            )?,
            Some(b"persisted".to_vec())
        );
        assert_eq!(idb.clear_origin("p1", "https://site-a.test")?, 1);
        assert_eq!(storage.profile_bytes()?, 0);
    }

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn sse_chunked_stream_and_websocket_codec_broker() -> Result<(), Box<dyn std::error::Error>> {
    use axp_browser_net::{
        FilterEngine, SseParser, WebSocketBroker, WsFrame, WsOpcode, build_upgrade_request,
        compute_accept_key, decode_server_frame, encode_client_frame, generate_client_key,
        validate_upgrade_response,
    };

    let mut parser = SseParser::new(1024);
    assert!(parser.push(b"data: hel")?.is_empty());
    assert!(parser.push(b"lo\ndata: wor")?.is_empty());
    let events = parser.push(b"ld\n\n")?;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, "message");
    assert_eq!(events[0].data, "hello\nworld");

    let client_key = generate_client_key()?;
    let req = build_upgrade_request("ws://127.0.0.1:9001/ws", &client_key, None, Some("echo"))?;
    assert!(req.contains("Upgrade: websocket\r\n"));
    let accept = compute_accept_key(&client_key);
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\
         Sec-WebSocket-Protocol: echo\r\n\r\n"
    );
    assert_eq!(
        validate_upgrade_response(&resp, &client_key)?.as_deref(),
        Some("echo")
    );

    let frame = WsFrame {
        fin: true,
        opcode: WsOpcode::Text,
        payload: b"ping".to_vec(),
    };
    let wire = encode_client_frame(&frame, [0xAA, 0xBB, 0xCC, 0xDD])?;
    assert_eq!(wire[1] & 0x80, 0x80);
    let server_wire = [0x81, 0x04, b'p', b'o', b'n', b'g'];
    let decoded = decode_server_frame(&server_wire, 128)?;
    assert_eq!(
        decoded.map(|(f, n)| (f.payload, n)),
        Some((b"pong".to_vec(), 6))
    );

    let engine = Arc::new(FilterEngine::from_easylist("||blocked.example^"));
    let mut broker =
        WebSocketBroker::new(IpFilterPolicy::AllowLoopback, 1).with_filter_engine(engine);
    let blocked = broker
        .authorize_connect("p1", Some("https://app.test"), "wss://blocked.example/ws")
        .await;
    assert!(matches!(blocked, Err(NetError::BlockedByFilter { .. })));

    let t1 = broker
        .authorize_connect("p1", Some("http://127.0.0.1"), "ws://127.0.0.1:9001/ws")
        .await?;
    assert_eq!(broker.active_count("p1", "ws://127.0.0.1:9001"), 1);
    assert!(
        broker
            .authorize_connect("p1", Some("http://127.0.0.1"), "ws://127.0.0.1:9001/ws2")
            .await
            .is_err()
    );
    assert!(broker.release(t1.id));
    assert_eq!(broker.total_active(), 0);
    Ok(())
}

#[tokio::test]
async fn http3_fallback_to_tcp_and_ssrf_blocks_before_udp_dial()
-> Result<(), Box<dyn std::error::Error>> {
    use axp_browser_net::DEFAULT_H3_FALLBACK_DELAY;
    use std::time::{Duration, Instant};
    use tokio::net::UdpSocket;

    // SSRF-blocked loopback IP must fail before any UDP datagram is sent.
    let ssrf_udp = UdpSocket::bind("127.0.0.1:0").await?;
    let ssrf_port = ssrf_udp.local_addr()?.port();
    let ssrf_origin = format!("https://127.0.0.1:{ssrf_port}");

    let ssrf_client = NetworkClient::new(NetworkClientConfig::default())?.with_http3(true);
    {
        let mut alt_svc = ssrf_client
            .alt_svc_store()
            .lock()
            .map_err(|_| "alt_svc mutex poisoned".to_owned())?;
        alt_svc.record_header(
            "",
            &ssrf_origin,
            &format!(r#"h3=":{ssrf_port}"; ma=3600"#),
            Instant::now(),
        );
    }

    let ssrf_err = ssrf_client.get(&format!("{ssrf_origin}/secret")).await;
    assert!(matches!(ssrf_err, Err(NetError::SsrfBlocked { .. })));

    let mut udp_buf = [0u8; 64];
    let recv_res =
        tokio::time::timeout(Duration::from_millis(50), ssrf_udp.recv_from(&mut udp_buf)).await;
    assert!(recv_res.is_err(), "SSRF-blocked request must not dial UDP");

    // Silent UDP socket stalls QUIC; client must fall back to TCP after ~250ms.
    let silent_udp = UdpSocket::bind("127.0.0.1:0").await?;
    let silent_udp_port = silent_udp.local_addr()?.port();
    let tcp_listener = TcpListener::bind("127.0.0.1:0").await?;
    let tcp_port = tcp_listener.local_addr()?.port();
    let (accept_tx, accept_rx) = tokio::sync::oneshot::channel();
    let accepted = Arc::new(AtomicUsize::new(0));
    let accepted_srv = Arc::clone(&accepted);
    let srv = tokio::spawn(async move {
        if let Ok((sock, _)) = tcp_listener.accept().await {
            accepted_srv.fetch_add(1, Ordering::SeqCst);
            let _ = accept_tx.send(Instant::now());
            drop(sock);
        }
    });

    let origin = format!("https://127.0.0.1:{tcp_port}");
    let fallback_client = NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::AllowLoopback,
        connect_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(3),
        ..NetworkClientConfig::default()
    })?
    .with_http3(true);
    {
        let mut alt_svc = fallback_client
            .alt_svc_store()
            .lock()
            .map_err(|_| "alt_svc mutex poisoned".to_owned())?;
        alt_svc.record_header(
            "",
            &origin,
            &format!(r#"h3=":{silent_udp_port}"; ma=3600"#),
            Instant::now(),
        );
    }

    let start = Instant::now();
    let fallback_err = fallback_client.get(&format!("{origin}/probe")).await;
    let accepted_at = accept_rx.await?;
    let accept_elapsed = accepted_at.duration_since(start);

    assert_eq!(accepted.load(Ordering::SeqCst), 1);
    assert!(fallback_err.is_err());
    assert!(
        accept_elapsed >= DEFAULT_H3_FALLBACK_DELAY.saturating_sub(Duration::from_millis(50)),
        "expected TCP fallback after H3 delay (~250ms), got {accept_elapsed:?}"
    );
    assert!(
        accept_elapsed < Duration::from_millis(1500),
        "expected TCP fallback well before connect_timeout (2s), got {accept_elapsed:?}"
    );

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn proxy_loopback_rejected_under_public_only() -> Result<(), Box<dyn std::error::Error>> {
    let client = NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::PublicOnly,
        proxy_url: Some("http://127.0.0.1:8080".to_owned()),
        ..NetworkClientConfig::default()
    })?;
    let err = client.get("http://example.test/resource").await;
    assert!(
        matches!(err, Err(NetError::SsrfBlocked { .. })),
        "expected SsrfBlocked for loopback proxy under PublicOnly, got {err:?}"
    );
    Ok(())
}

#[tokio::test]
async fn proxy_literal_private_ip_target_rejected_under_public_only()
-> Result<(), Box<dyn std::error::Error>> {
    let client = NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::PublicOnly,
        proxy_url: Some("http://93.184.216.34:8080".to_owned()),
        ..NetworkClientConfig::default()
    })?;
    for url in [
        "http://169.254.169.254/latest/meta-data/",
        "http://127.0.0.1/",
        "http://[::1]/",
    ] {
        let err = client.get(url).await;
        assert!(
            matches!(err, Err(NetError::SsrfBlocked { .. })),
            "expected SsrfBlocked for {url} with proxy configured, got {err:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn proxy_forwards_http_absolute_uri_with_auth_and_handles_rejections()
-> Result<(), Box<dyn std::error::Error>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let expected_auth = format!("Basic {}", axp_browser_net::base64_encode(b"alice:secret"));

    let ok_listener = TcpListener::bind("127.0.0.1:0").await?;
    let ok_addr = ok_listener.local_addr()?;
    let (req_tx, req_rx) = tokio::sync::oneshot::channel::<String>();
    let ok_srv = tokio::spawn(async move {
        if let Ok((mut stream, _)) = ok_listener.accept().await {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            let _ = req_tx.send(String::from_utf8_lossy(&buf).into_owned());
            let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
            let _ = stream.write_all(resp).await;
        }
    });

    let client = NetworkClient::new(NetworkClientConfig {
        ip_policy: IpFilterPolicy::AllowLoopback,
        proxy_url: Some(format!("http://alice:secret@{ok_addr}")),
        ..NetworkClientConfig::default()
    })?;
    let resp = client.get("http://origin.example/hello?x=1#frag").await?;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, b"ok");
    let raw_req = req_rx.await?;
    assert!(
        raw_req.starts_with("GET http://origin.example/hello?x=1 HTTP/1.1\r\n"),
        "expected absolute-URI request line, got: {raw_req}"
    );
    let lower = raw_req.to_ascii_lowercase();
    assert!(
        lower.contains(&format!(
            "proxy-authorization: {}",
            expected_auth.to_ascii_lowercase()
        )),
        "expected Proxy-Authorization header, got: {raw_req}"
    );
    let _ = ok_srv.await;

    for status_line in [
        "HTTP/1.1 407 Proxy Authentication Required",
        "HTTP/1.1 502 Bad Gateway",
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let line = status_line.to_owned();
        let srv = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let resp = format!("{line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });
        let err_client = NetworkClient::new(NetworkClientConfig {
            ip_policy: IpFilterPolicy::AllowLoopback,
            proxy_url: Some(format!("http://{addr}")),
            ..NetworkClientConfig::default()
        })?;
        let err = err_client.get("https://origin.example/secure").await;
        assert!(
            matches!(err, Err(NetError::Http(_))),
            "expected NetError::Http for CONNECT {status_line}, got {err:?}"
        );
        let _ = srv.await;
    }

    Ok(())
}

// Test ECDSA P-256 CA + CA-signed end-entity leaf certificate for IP:127.0.0.1 (valid 2026..2126).
const H2_FALLBACK_CA_CERT_DER: &[u8] = &[
    0x30, 0x82, 0x01, 0x72, 0x30, 0x82, 0x01, 0x18, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x14, 0x30,
    0x20, 0xf6, 0xd9, 0x21, 0xc9, 0xa1, 0x22, 0x16, 0x82, 0xb6, 0x42, 0xef, 0x96, 0x8e, 0x9e, 0xe2,
    0x46, 0xa9, 0x8e, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x30,
    0x16, 0x31, 0x14, 0x30, 0x12, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x0b, 0x61, 0x78, 0x70, 0x2d,
    0x74, 0x65, 0x73, 0x74, 0x2d, 0x63, 0x61, 0x30, 0x20, 0x17, 0x0d, 0x32, 0x36, 0x31, 0x32, 0x32,
    0x31, 0x31, 0x35, 0x31, 0x31, 0x33, 0x37, 0x5a, 0x18, 0x0f, 0x32, 0x31, 0x32, 0x36, 0x31, 0x31,
    0x32, 0x37, 0x31, 0x35, 0x31, 0x31, 0x33, 0x37, 0x5a, 0x30, 0x16, 0x31, 0x14, 0x30, 0x12, 0x06,
    0x03, 0x55, 0x04, 0x03, 0x0c, 0x0b, 0x61, 0x78, 0x70, 0x2d, 0x74, 0x65, 0x73, 0x74, 0x2d, 0x63,
    0x61, 0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08,
    0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04, 0x9d, 0x62, 0x71, 0x28,
    0xe8, 0xd7, 0xa3, 0xe5, 0x2f, 0x1f, 0x80, 0x95, 0xe9, 0x87, 0xc3, 0x29, 0xbf, 0xa9, 0xb9, 0x65,
    0xfd, 0xbd, 0x3b, 0xf4, 0xbd, 0x1b, 0x39, 0xe1, 0xb1, 0x4b, 0xa1, 0xed, 0x6b, 0x90, 0xd9, 0xcf,
    0x96, 0x7f, 0x4a, 0x57, 0x5a, 0x65, 0x13, 0x26, 0xcb, 0xd2, 0x2e, 0xac, 0xea, 0x00, 0xf3, 0xe6,
    0xb2, 0x3b, 0x03, 0xd3, 0xae, 0x1e, 0x2c, 0xa9, 0x37, 0xd4, 0xc5, 0xcd, 0xa3, 0x42, 0x30, 0x40,
    0x30, 0x0f, 0x06, 0x03, 0x55, 0x1d, 0x13, 0x01, 0x01, 0xff, 0x04, 0x05, 0x30, 0x03, 0x01, 0x01,
    0xff, 0x30, 0x0e, 0x06, 0x03, 0x55, 0x1d, 0x0f, 0x01, 0x01, 0xff, 0x04, 0x04, 0x03, 0x02, 0x01,
    0x06, 0x30, 0x1d, 0x06, 0x03, 0x55, 0x1d, 0x0e, 0x04, 0x16, 0x04, 0x14, 0x17, 0xa1, 0x93, 0x8d,
    0x27, 0x8a, 0x36, 0x8d, 0xf0, 0xab, 0xe6, 0x8f, 0xcc, 0x0f, 0x40, 0x51, 0x67, 0x0c, 0x50, 0xe8,
    0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x03, 0x48, 0x00, 0x30,
    0x45, 0x02, 0x20, 0x1f, 0xb7, 0xf5, 0x68, 0x35, 0xe2, 0x14, 0xc0, 0x27, 0xd4, 0x38, 0xde, 0x36,
    0x9c, 0x7d, 0xa0, 0x20, 0x1e, 0x6a, 0x53, 0x1b, 0x53, 0xc1, 0x50, 0x2e, 0x3a, 0x77, 0xaa, 0x58,
    0x77, 0x42, 0xf8, 0x02, 0x21, 0x00, 0xbf, 0x44, 0x5f, 0x92, 0xde, 0x9b, 0x80, 0x42, 0x72, 0x76,
    0x8f, 0x60, 0x64, 0x5a, 0x54, 0x00, 0x9e, 0xde, 0x62, 0x7a, 0xc1, 0xd9, 0x34, 0x8f, 0xb1, 0x2b,
    0xe8, 0xc5, 0x5f, 0x9f, 0xc4, 0xa6,
];

const H2_FALLBACK_LEAF_CERT_DER: &[u8] = &[
    0x30, 0x82, 0x01, 0xb6, 0x30, 0x82, 0x01, 0x5c, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x14, 0x7f,
    0xc1, 0x30, 0x43, 0xaa, 0x5c, 0x5d, 0x41, 0x43, 0x01, 0x23, 0x60, 0x51, 0x79, 0xa4, 0x51, 0x61,
    0x53, 0xb0, 0x4e, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x30,
    0x16, 0x31, 0x14, 0x30, 0x12, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x0b, 0x61, 0x78, 0x70, 0x2d,
    0x74, 0x65, 0x73, 0x74, 0x2d, 0x63, 0x61, 0x30, 0x20, 0x17, 0x0d, 0x32, 0x36, 0x31, 0x32, 0x32,
    0x31, 0x31, 0x35, 0x31, 0x31, 0x33, 0x37, 0x5a, 0x18, 0x0f, 0x32, 0x31, 0x32, 0x36, 0x31, 0x31,
    0x32, 0x37, 0x31, 0x35, 0x31, 0x31, 0x33, 0x37, 0x5a, 0x30, 0x14, 0x31, 0x12, 0x30, 0x10, 0x06,
    0x03, 0x55, 0x04, 0x03, 0x0c, 0x09, 0x31, 0x32, 0x37, 0x2e, 0x30, 0x2e, 0x30, 0x2e, 0x31, 0x30,
    0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86,
    0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04, 0x7e, 0x57, 0x8e, 0x78, 0x1d, 0x7f,
    0xd8, 0xec, 0xb6, 0x2b, 0xdc, 0xb6, 0xc1, 0x2b, 0xa0, 0xeb, 0xbc, 0x34, 0x3c, 0x82, 0xf1, 0xcf,
    0xb2, 0x74, 0x1d, 0x6e, 0x74, 0x04, 0x72, 0xe0, 0xa5, 0x90, 0xdd, 0xeb, 0x56, 0x80, 0xe3, 0x21,
    0x97, 0xda, 0x57, 0xd8, 0x8e, 0x0f, 0xe2, 0x69, 0xb4, 0x33, 0x39, 0xc3, 0x8a, 0xe1, 0x6f, 0x00,
    0x02, 0x4e, 0x58, 0xdd, 0xc2, 0xe3, 0x6f, 0xc2, 0x7b, 0xdc, 0xa3, 0x81, 0x87, 0x30, 0x81, 0x84,
    0x30, 0x0c, 0x06, 0x03, 0x55, 0x1d, 0x13, 0x01, 0x01, 0xff, 0x04, 0x02, 0x30, 0x00, 0x30, 0x0e,
    0x06, 0x03, 0x55, 0x1d, 0x0f, 0x01, 0x01, 0xff, 0x04, 0x04, 0x03, 0x02, 0x07, 0x80, 0x30, 0x13,
    0x06, 0x03, 0x55, 0x1d, 0x25, 0x04, 0x0c, 0x30, 0x0a, 0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05,
    0x07, 0x03, 0x01, 0x30, 0x0f, 0x06, 0x03, 0x55, 0x1d, 0x11, 0x04, 0x08, 0x30, 0x06, 0x87, 0x04,
    0x7f, 0x00, 0x00, 0x01, 0x30, 0x1d, 0x06, 0x03, 0x55, 0x1d, 0x0e, 0x04, 0x16, 0x04, 0x14, 0x62,
    0x0d, 0x11, 0xe6, 0x3e, 0x5b, 0xf1, 0xaa, 0x20, 0x9d, 0xeb, 0x87, 0xd6, 0x71, 0x42, 0x09, 0x17,
    0x29, 0xb4, 0xe4, 0x30, 0x1f, 0x06, 0x03, 0x55, 0x1d, 0x23, 0x04, 0x18, 0x30, 0x16, 0x80, 0x14,
    0x17, 0xa1, 0x93, 0x8d, 0x27, 0x8a, 0x36, 0x8d, 0xf0, 0xab, 0xe6, 0x8f, 0xcc, 0x0f, 0x40, 0x51,
    0x67, 0x0c, 0x50, 0xe8, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02,
    0x03, 0x48, 0x00, 0x30, 0x45, 0x02, 0x20, 0x66, 0x3f, 0x90, 0x8c, 0x5a, 0xe8, 0xec, 0x6a, 0x25,
    0x61, 0x91, 0x50, 0xf6, 0x37, 0xe9, 0xcd, 0x56, 0xa0, 0x22, 0x63, 0xab, 0xb2, 0xf6, 0x2e, 0xc0,
    0xa1, 0x8d, 0xb9, 0xb6, 0x1e, 0x8e, 0x44, 0x02, 0x21, 0x00, 0xc1, 0x5a, 0x0f, 0x67, 0x3e, 0x35,
    0xb4, 0xf9, 0x43, 0x6f, 0xe8, 0x25, 0xf4, 0x27, 0x26, 0x91, 0xd5, 0x73, 0x57, 0x44, 0xdb, 0x1e,
    0xb0, 0x74, 0x21, 0x5b, 0x69, 0x41, 0xff, 0x4b, 0x9f, 0x1b,
];

const H2_FALLBACK_LEAF_KEY_PKCS8_DER: &[u8] = &[
    0x30, 0x81, 0x87, 0x02, 0x01, 0x00, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02,
    0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x04, 0x6d, 0x30, 0x6b, 0x02,
    0x01, 0x01, 0x04, 0x20, 0xd9, 0x49, 0xf5, 0xc1, 0xad, 0xa7, 0xda, 0xe8, 0xf6, 0x17, 0xfd, 0xff,
    0x9b, 0x07, 0x58, 0x75, 0xfc, 0x21, 0x7d, 0x81, 0x40, 0x04, 0x34, 0xa4, 0xda, 0x4d, 0xb2, 0x56,
    0xcf, 0xc3, 0xfa, 0xd6, 0xa1, 0x44, 0x03, 0x42, 0x00, 0x04, 0x7e, 0x57, 0x8e, 0x78, 0x1d, 0x7f,
    0xd8, 0xec, 0xb6, 0x2b, 0xdc, 0xb6, 0xc1, 0x2b, 0xa0, 0xeb, 0xbc, 0x34, 0x3c, 0x82, 0xf1, 0xcf,
    0xb2, 0x74, 0x1d, 0x6e, 0x74, 0x04, 0x72, 0xe0, 0xa5, 0x90, 0xdd, 0xeb, 0x56, 0x80, 0xe3, 0x21,
    0x97, 0xda, 0x57, 0xd8, 0x8e, 0x0f, 0xe2, 0x69, 0xb4, 0x33, 0x39, 0xc3, 0x8a, 0xe1, 0x6f, 0x00,
    0x02, 0x4e, 0x58, 0xdd, 0xc2, 0xe3, 0x6f, 0xc2, 0x7b, 0xdc,
];

#[tokio::test]
async fn http2_protocol_error_falls_back_to_http1_over_fresh_tls()
-> Result<(), Box<dyn std::error::Error>> {
    use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use tokio_rustls::TlsAcceptor;

    let ca_cert = CertificateDer::from(H2_FALLBACK_CA_CERT_DER.to_vec());
    let leaf_cert = CertificateDer::from(H2_FALLBACK_LEAF_CERT_DER.to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        H2_FALLBACK_LEAF_KEY_PKCS8_DER.to_vec(),
    ));
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut server_cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![leaf_cert], key)?;
    server_cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(server_cfg));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let h2_hits = Arc::new(AtomicUsize::new(0));
    let h1_hits = Arc::new(AtomicUsize::new(0));
    let h2_hits_srv = Arc::clone(&h2_hits);
    let h1_hits_srv = Arc::clone(&h1_hits);

    let srv = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((tcp, _)) = listener.accept().await else {
                break;
            };
            let Ok(mut tls) = acceptor.accept(tcp).await else {
                continue;
            };
            let alpn = tls.get_ref().1.alpn_protocol().map(<[u8]>::to_vec);
            if alpn.as_deref() == Some(b"h2") {
                h2_hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut preface = [0u8; 24];
                let _ = tls.read_exact(&mut preface).await;
                // Send empty SETTINGS followed by GOAWAY(PROTOCOL_ERROR) and close.
                let settings_and_goaway: &[u8] = &[
                    0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x07,
                    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
                ];
                let _ = tls.write_all(settings_and_goaway).await;
                let _ = tls.shutdown().await;
            } else if alpn.as_deref() == Some(b"http/1.1") {
                h1_hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 2048];
                let _ = tls.read(&mut buf).await;
                let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\nh1-fallback";
                let _ = tls.write_all(resp).await;
                let _ = tls.shutdown().await;
            }
        }
    });

    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca_cert)?;
    let client = NetworkClient::with_custom_roots(
        NetworkClientConfig {
            ip_policy: IpFilterPolicy::AllowLoopback,
            ..NetworkClientConfig::default()
        },
        roots,
    )?;

    let resp = client.get(&format!("https://{addr}/catalog")).await?;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, b"h1-fallback");
    assert_eq!(h2_hits.load(Ordering::SeqCst), 1);
    assert_eq!(h1_hits.load(Ordering::SeqCst), 1);

    let _ = srv.await;
    Ok(())
}
