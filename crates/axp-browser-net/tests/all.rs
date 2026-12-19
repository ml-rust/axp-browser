//! Consolidated integration tests for `axp-browser-net`.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_net::{
    NetError, TransferBroker, TransferLimits, sanitize_filename, sanitize_redirect_headers,
    sha256_hex,
};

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
