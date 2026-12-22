//! Bounded, symlink-safe local crash report store and opt-in HTTPS uploader.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axp_browser_net::{NetworkClient, NetworkRequest};
use axp_browser_proto::{
    CrashReport, check_path_not_symlink, unique_temp_path, write_and_sync_temp,
};
use http::Method;

use crate::error::HostError;

/// Maximum number of crash reports retained on disk (oldest pruned FIFO).
pub const MAX_CRASH_REPORTS: usize = 20;

/// Maximum serialized size in bytes for a single crash report or upload payload.
pub const MAX_CRASH_REPORT_BYTES: usize = 64 * 1024;

/// Deduplication window in seconds for reports sharing `(kind, sanitized_url)`.
pub const CRASH_DEDUP_WINDOW_SECS: u64 = 60;

const SUBMIT_TIMEOUT: Duration = Duration::from_secs(10);
const DEDUP_WINDOW_MS: u64 = CRASH_DEDUP_WINDOW_SECS * 1000;

/// Bounded local JSON store for [`CrashReport`] records under `<crashes_dir>/`.
#[derive(Debug, Clone)]
pub struct CrashStore {
    crashes_dir: PathBuf,
}

impl CrashStore {
    /// Create a crash store rooted at `crashes_dir`.
    #[must_use]
    pub fn new(crashes_dir: PathBuf) -> Self {
        Self { crashes_dir }
    }

    /// Return the configured directory path.
    #[must_use]
    pub fn crashes_dir(&self) -> &Path {
        &self.crashes_dir
    }

    /// Persist `report` atomically after size, symlink, dedup, and FIFO checks.
    ///
    /// Returns `Ok(false)` when an existing report with the same
    /// `(kind, sanitized_url)` falls within [`CRASH_DEDUP_WINDOW_SECS`].
    pub fn write(&self, report: &CrashReport) -> Result<bool, HostError> {
        validate_report_id(&report.report_id)?;

        let payload = serde_json::to_vec(report)
            .map_err(|err| HostError::Storage(format!("serialize crash report: {err}")))?;
        if payload.len() > MAX_CRASH_REPORT_BYTES {
            return Err(HostError::InvalidInput(format!(
                "crash report exceeds {MAX_CRASH_REPORT_BYTES} bytes ({} bytes)",
                payload.len()
            )));
        }

        ensure_crashes_dir(&self.crashes_dir)?;

        let mut existing = self.list()?;
        if is_duplicate(&existing, report) {
            return Ok(false);
        }

        let target_path = self.report_path(&report.report_id);
        ensure_not_symlink(&target_path)?;

        let temp_path = unique_temp_path(&self.crashes_dir, ".crash.tmp.");
        if let Err(err) = write_and_sync_temp(&temp_path, &payload) {
            let _ = fs::remove_file(&temp_path);
            return Err(HostError::Storage(format!(
                "write crash report temp: {err}"
            )));
        }
        if let Err(err) = fs::rename(&temp_path, &target_path) {
            let _ = fs::remove_file(&temp_path);
            return Err(HostError::Storage(format!("commit crash report: {err}")));
        }

        existing.push(report.clone());
        self.prune_overflow(existing)?;
        Ok(true)
    }

    /// List stored crash reports sorted newest-first.
    pub fn list(&self) -> Result<Vec<CrashReport>, HostError> {
        let exists = ensure_not_symlink(&self.crashes_dir)?;
        if !exists {
            return Ok(Vec::new());
        }

        let entries = fs::read_dir(&self.crashes_dir)
            .map_err(|err| HostError::Storage(format!("read crashes dir: {err}")))?;

        let mut reports = Vec::new();
        for entry in entries {
            let entry =
                entry.map_err(|err| HostError::Storage(format!("read crashes entry: {err}")))?;
            let path = entry.path();
            if !is_report_json_file(&path) {
                continue;
            }
            if ensure_not_symlink(&path).is_err() {
                continue;
            }
            let bytes = fs::read(&path)
                .map_err(|err| HostError::Storage(format!("read crash report: {err}")))?;
            if bytes.len() > MAX_CRASH_REPORT_BYTES {
                continue;
            }
            if let Ok(report) = serde_json::from_slice::<CrashReport>(&bytes) {
                reports.push(report);
            }
        }

        reports.sort_by(|a, b| {
            b.timestamp_ms
                .cmp(&a.timestamp_ms)
                .then_with(|| b.report_id.cmp(&a.report_id))
        });
        Ok(reports)
    }

    /// Delete the report matching `report_id`, returning `true` if it existed.
    pub fn delete(&self, report_id: &str) -> Result<bool, HostError> {
        validate_report_id(report_id)?;
        let dir_exists = ensure_not_symlink(&self.crashes_dir)?;
        if !dir_exists {
            return Ok(false);
        }

        let target_path = self.report_path(report_id);
        let file_exists = ensure_not_symlink(&target_path)?;
        if !file_exists {
            return Ok(false);
        }

        match fs::remove_file(&target_path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
            Err(err) => Err(HostError::Storage(format!("delete crash report: {err}"))),
        }
    }

    /// Remove all stored `.json` crash reports in the store directory.
    pub fn clear(&self) -> Result<(), HostError> {
        let dir_exists = ensure_not_symlink(&self.crashes_dir)?;
        if !dir_exists {
            return Ok(());
        }

        let entries = fs::read_dir(&self.crashes_dir)
            .map_err(|err| HostError::Storage(format!("read crashes dir: {err}")))?;

        for entry in entries {
            let entry =
                entry.map_err(|err| HostError::Storage(format!("read crashes entry: {err}")))?;
            let path = entry.path();
            ensure_not_symlink(&path)?;
            if !is_report_json_file(&path) {
                continue;
            }
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(HostError::Storage(format!("clear crash report: {err}"))),
            }
        }
        Ok(())
    }

    fn report_path(&self, report_id: &str) -> PathBuf {
        self.crashes_dir.join(format!("{report_id}.json"))
    }

    fn prune_overflow(&self, mut reports: Vec<CrashReport>) -> Result<(), HostError> {
        reports.sort_by(|a, b| {
            b.timestamp_ms
                .cmp(&a.timestamp_ms)
                .then_with(|| b.report_id.cmp(&a.report_id))
        });

        for report in reports.into_iter().skip(MAX_CRASH_REPORTS) {
            let path = self.report_path(&report.report_id);
            ensure_not_symlink(&path)?;
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(HostError::Storage(format!("prune old crash report: {err}")));
                }
            }
        }
        Ok(())
    }
}

/// Submit a serialized crash report payload to an explicit `https://` endpoint.
///
/// Never called automatically. Sends a cookie-less `POST` with
/// `Content-Type: application/json` and enforces a 10-second timeout.
pub async fn submit_report(
    client: &NetworkClient,
    endpoint: &str,
    payload_json: &[u8],
) -> Result<u16, HostError> {
    if !endpoint.starts_with("https://") {
        return Err(HostError::InvalidInput(
            "crash report endpoint must use https://".to_owned(),
        ));
    }
    if payload_json.len() > MAX_CRASH_REPORT_BYTES {
        return Err(HostError::InvalidInput(format!(
            "crash report payload exceeds {MAX_CRASH_REPORT_BYTES} bytes ({} bytes)",
            payload_json.len()
        )));
    }

    let request = NetworkRequest {
        method: Method::POST,
        url: endpoint.to_owned(),
        headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
        body: Some(payload_json.to_vec()),
        max_body_bytes: Some(MAX_CRASH_REPORT_BYTES),
        cookie_context: None,
        cors_request_origin: None,
    };

    let response = tokio::time::timeout(SUBMIT_TIMEOUT, client.send(request))
        .await
        .map_err(|_| HostError::Server("crash report submission timed out".to_owned()))?
        .map_err(|err| HostError::Server(format!("crash report submission failed: {err}")))?;
    Ok(response.status)
}

fn ensure_not_symlink(path: &Path) -> Result<bool, HostError> {
    check_path_not_symlink(path).map_err(|err| HostError::Storage(err.to_string()))
}

fn ensure_crashes_dir(dir: &Path) -> Result<(), HostError> {
    let exists = ensure_not_symlink(dir)?;
    if exists {
        return Ok(());
    }
    fs::create_dir_all(dir)
        .map_err(|err| HostError::Storage(format!("create crashes dir: {err}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|err| HostError::Storage(format!("chmod crashes dir: {err}")))?;
    }
    Ok(())
}

fn is_report_json_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    !name.starts_with('.') && name.ends_with(".json")
}

fn validate_report_id(report_id: &str) -> Result<(), HostError> {
    if report_id.is_empty() || report_id.len() > 128 {
        return Err(HostError::InvalidInput(
            "report_id must be between 1 and 128 characters".to_owned(),
        ));
    }
    let valid = report_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.');
    if !valid || report_id.starts_with('.') || report_id.contains("..") {
        return Err(HostError::InvalidInput(
            "report_id contains invalid path characters".to_owned(),
        ));
    }
    Ok(())
}

fn is_duplicate(existing: &[CrashReport], candidate: &CrashReport) -> bool {
    existing.iter().any(|prev| {
        prev.kind == candidate.kind
            && prev.sanitized_url == candidate.sanitized_url
            && candidate.timestamp_ms.abs_diff(prev.timestamp_ms) < DEDUP_WINDOW_MS
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axp_browser_proto::CrashKind;

    fn temp_crashes_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "axp-crash-store-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn sample_report(id: &str, ts_ms: u64, kind: CrashKind, url: Option<&str>) -> CrashReport {
        CrashReport {
            report_id: id.to_owned(),
            timestamp_ms: ts_ms,
            kind,
            app_version: "0.1.0".to_owned(),
            message: format!("crash {id}"),
            renderer_slot: Some(1),
            sanitized_url: url.map(str::to_owned),
        }
    }

    #[test]
    fn enforces_fifo_cap_of_twenty_reports() {
        let dir = temp_crashes_dir("fifo");
        let store = CrashStore::new(dir.clone());

        for idx in 0..25u64 {
            let report = sample_report(
                &format!("r-{idx:02}"),
                1_000 + idx * 120_000,
                CrashKind::RendererExit {
                    exit_code: Some(1),
                    signal: None,
                },
                Some("https://example.com/"),
            );
            assert_eq!(store.write(&report), Ok(true));
        }

        let listed = store.list().expect("list reports");
        assert_eq!(listed.len(), MAX_CRASH_REPORTS);
        assert_eq!(listed[0].report_id, "r-24");
        assert_eq!(listed[MAX_CRASH_REPORTS - 1].report_id, "r-05");

        assert_eq!(store.delete("r-24"), Ok(true));
        assert_eq!(store.delete("r-24"), Ok(false));
        assert_eq!(store.clear(), Ok(()));
        assert!(store.list().expect("empty list").is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_report_over_64_kib() {
        let dir = temp_crashes_dir("size");
        let store = CrashStore::new(dir.clone());

        let mut report = sample_report(
            "huge",
            1_000,
            CrashKind::HostPanic,
            Some("https://example.com/"),
        );
        report.message = "x".repeat(MAX_CRASH_REPORT_BYTES + 1);

        let err = store.write(&report).expect_err("must reject >64 KiB");
        assert!(matches!(err, HostError::InvalidInput(_)));
        assert!(store.list().expect("list").is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deduplicates_within_60_second_window() {
        let dir = temp_crashes_dir("dedup");
        let store = CrashStore::new(dir.clone());

        let first = sample_report(
            "d-1",
            100_000,
            CrashKind::IpcProtocolError,
            Some("https://example.com/a"),
        );
        let dup = sample_report(
            "d-2",
            159_999,
            CrashKind::IpcProtocolError,
            Some("https://example.com/a"),
        );
        let after_window = sample_report(
            "d-3",
            160_000,
            CrashKind::IpcProtocolError,
            Some("https://example.com/a"),
        );
        let diff_url = sample_report(
            "d-4",
            110_000,
            CrashKind::IpcProtocolError,
            Some("https://example.com/b"),
        );
        let diff_kind = sample_report(
            "d-5",
            110_000,
            CrashKind::RendererTaskPanic,
            Some("https://example.com/a"),
        );

        assert_eq!(store.write(&first), Ok(true));
        assert_eq!(store.write(&dup), Ok(false));
        assert_eq!(store.write(&after_window), Ok(true));
        assert_eq!(store.write(&diff_url), Ok(true));
        assert_eq!(store.write(&diff_kind), Ok(true));
        assert_eq!(store.list().expect("list").len(), 4);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_leading_dot_report_id() {
        assert!(matches!(
            validate_report_id(".hidden"),
            Err(HostError::InvalidInput(_))
        ));
        assert!(matches!(
            validate_report_id("."),
            Err(HostError::InvalidInput(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_crashes_dir_and_report_file() {
        use std::os::unix::fs::symlink;

        let base = temp_crashes_dir("symlink");
        fs::create_dir_all(&base).expect("create base");
        let real_dir = base.join("real");
        fs::create_dir_all(&real_dir).expect("create real");
        let link_dir = base.join("link");
        symlink(&real_dir, &link_dir).expect("symlink dir");

        let report = sample_report("s-1", 1_000, CrashKind::HostPanic, None);
        let link_store = CrashStore::new(link_dir);
        assert!(matches!(
            link_store.write(&report),
            Err(HostError::Storage(_))
        ));
        assert!(matches!(link_store.list(), Err(HostError::Storage(_))));

        let real_store = CrashStore::new(real_dir.clone());
        let dummy = base.join("dummy.json");
        fs::write(&dummy, b"{}").expect("write dummy");
        symlink(&dummy, real_dir.join("s-1.json")).expect("symlink file");
        assert!(matches!(
            real_store.write(&report),
            Err(HostError::Storage(_))
        ));
        assert!(matches!(
            real_store.delete("s-1"),
            Err(HostError::Storage(_))
        ));

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn list_and_write_ignore_stray_non_json_symlink() {
        use std::os::unix::fs::symlink;

        let base = temp_crashes_dir("stray-symlink");
        fs::create_dir_all(&base).expect("create dir");
        let target = base.join("other.txt");
        fs::write(&target, b"hello").expect("write target");
        let store_dir = base.join("crashes");
        fs::create_dir_all(&store_dir).expect("create store dir");
        symlink(&target, store_dir.join("notes.link")).expect("create stray symlink");

        let store = CrashStore::new(store_dir);
        let report = sample_report(
            "ok-1",
            1000,
            CrashKind::HostPanic,
            Some("https://example.com"),
        );
        assert!(
            store
                .write(&report)
                .expect("write should ignore stray symlink")
        );
        let listed = store.list().expect("list should ignore stray symlink");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].report_id, "ok-1");

        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn submit_report_rejects_non_https_endpoint() {
        let client = NetworkClient::new(axp_browser_net::NetworkClientConfig::default())
            .expect("create network client");
        let err = submit_report(&client, "http://example.com/crash", b"{}")
            .await
            .expect_err("must reject non-https");
        assert!(matches!(err, HostError::InvalidInput(_)));

        let err_size = submit_report(
            &client,
            "https://example.com/crash",
            &vec![b'a'; MAX_CRASH_REPORT_BYTES + 1],
        )
        .await
        .expect_err("must reject oversized payload");
        assert!(matches!(err_size, HostError::InvalidInput(_)));
    }
}
