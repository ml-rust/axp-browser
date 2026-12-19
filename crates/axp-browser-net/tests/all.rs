//! Consolidated integration smoke tests for `axp-browser-net`.

use axp_browser_net::{NetError, TransferLimits, sanitize_filename, sha256_hex};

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
