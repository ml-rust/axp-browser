//! Authoritative download lifecycle commands backed by [`crate::downloads::DownloadManager`].

use std::io::Read;
use std::path::Path;

use axp_browser_net::{IpFilterPolicy, check_ip_allowed};
use axp_browser_proto::{DownloadProgressEvent, DownloadState};
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use url::Host;

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{ActorContext, BrowserCommandService, ExecOptions};
use crate::error::HostError;
use crate::server::encode_hex;

const HASH_READ_CHUNK_BYTES: usize = 64 * 1024;

/// Typed summary of a browser-managed download backed by [`crate::downloads::DownloadManager`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadSummary {
    /// Stable monotonic download identifier.
    pub id: u64,
    /// Source URL of the download.
    pub url: String,
    /// Display filename resolved or suggested for the download.
    pub filename: String,
    /// Destination filesystem path for the completed file.
    pub dest_path: String,
    /// Current lifecycle state of the download.
    pub state: DownloadState,
    /// Total bytes written to disk so far.
    pub bytes_received: u64,
    /// Expected total byte length, when reported by the server.
    pub total_bytes: Option<u64>,
    /// Lowercase hex SHA-256 digest of the completed file, when available on disk.
    pub sha256_hex: Option<String>,
}

impl DownloadSummary {
    fn from_event(event: DownloadProgressEvent, sha256_hex: Option<String>) -> Self {
        Self {
            id: event.id,
            url: event.url,
            filename: event.filename,
            dest_path: event.dest_path,
            state: event.state,
            bytes_received: event.bytes_received,
            total_bytes: event.total_bytes,
            sha256_hex,
        }
    }

    fn dry_run_preview(url: &str, filename: Option<&str>) -> Self {
        let resolved_name = filename.unwrap_or("download").to_owned();
        Self {
            id: 0,
            url: url.to_owned(),
            filename: resolved_name,
            dest_path: String::new(),
            state: DownloadState::Queued,
            bytes_received: 0,
            total_bytes: None,
            sha256_hex: None,
        }
    }
}

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// Validate `url` and start a real streaming download through [`crate::downloads::DownloadManager`].
    ///
    /// On `opts.dry_run`, validates preconditions and returns a preview without initiating any
    /// transfer or mutating host state.
    pub async fn start_download(
        &self,
        _actor: &ActorContext,
        url: &str,
        filename: Option<&str>,
        opts: &ExecOptions,
    ) -> Result<DownloadSummary, HostError> {
        self.check_expected_revision(opts)?;
        validate_download_target_url(url)?;
        if opts.dry_run {
            return Ok(DownloadSummary::dry_run_preview(url, filename));
        }

        let event = {
            let manager = self.state.downloads_mutex().lock().await;
            let id = manager.start_download(url, filename).await?;
            manager
                .list()
                .await
                .into_iter()
                .find(|entry| entry.id == id)
                .ok_or_else(|| {
                    HostError::Storage(format!("started download {id} missing from manager"))
                })?
        };
        let rev = self.state.next_rev();
        self.state
            .notify_state_changed("state://browser/downloads", rev);
        let sha256_hex = maybe_hash_completed(&event).await;
        Ok(DownloadSummary::from_event(event, sha256_hex))
    }

    /// Return summaries for all downloads tracked by [`crate::downloads::DownloadManager`].
    #[must_use]
    pub async fn list_downloads(&self) -> Vec<DownloadSummary> {
        let events = {
            let manager = self.state.downloads_mutex().lock().await;
            manager.list().await
        };
        let mut out = Vec::with_capacity(events.len());
        for event in events {
            let sha256_hex = maybe_hash_completed(&event).await;
            out.push(DownloadSummary::from_event(event, sha256_hex));
        }
        out
    }

    /// Look up a single download summary by its identifier.
    pub async fn get_download(&self, id: u64) -> Result<DownloadSummary, HostError> {
        let event = {
            let manager = self.state.downloads_mutex().lock().await;
            manager
                .list()
                .await
                .into_iter()
                .find(|entry| entry.id == id)
                .ok_or_else(|| HostError::InvalidInput(format!("unknown download id: {id}")))?
        };
        let sha256_hex = maybe_hash_completed(&event).await;
        Ok(DownloadSummary::from_event(event, sha256_hex))
    }

    /// Cancel an active, queued, paused, or failed download through [`crate::downloads::DownloadManager`].
    pub async fn cancel_download(
        &self,
        _actor: &ActorContext,
        id: u64,
        opts: &ExecOptions,
    ) -> Result<DownloadSummary, HostError> {
        self.check_expected_revision(opts)?;
        let event = {
            let manager = self.state.downloads_mutex().lock().await;
            if opts.dry_run {
                let existing = manager
                    .list()
                    .await
                    .into_iter()
                    .find(|entry| entry.id == id)
                    .ok_or_else(|| HostError::InvalidInput(format!("unknown download id: {id}")))?;
                return Ok(DownloadSummary::from_event(existing, None));
            }
            manager.cancel(id).await?;
            manager
                .list()
                .await
                .into_iter()
                .find(|entry| entry.id == id)
                .ok_or_else(|| HostError::InvalidInput(format!("unknown download id: {id}")))?
        };
        let rev = self.state.next_rev();
        self.state
            .notify_state_changed("state://browser/downloads", rev);
        let sha256_hex = maybe_hash_completed(&event).await;
        Ok(DownloadSummary::from_event(event, sha256_hex))
    }
}

fn validate_download_target_url(raw: &str) -> Result<(), HostError> {
    let parsed = url::Url::parse(raw)
        .map_err(|err| HostError::InvalidInput(format!("invalid download url: {err}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(HostError::InvalidInput(format!(
            "unsupported download scheme `{}`; expected http or https",
            parsed.scheme()
        )));
    }
    let host = parsed
        .host()
        .ok_or_else(|| HostError::InvalidInput("download url is missing a host".to_owned()))?;
    // Reject private, link-local, unspecified, and metadata IP literals at command entry.
    // Loopback allowance is governed by `NetworkClient`'s configured SSRF policy during transfer.
    match host {
        Host::Ipv4(ip) => {
            check_ip_allowed(std::net::IpAddr::V4(ip), IpFilterPolicy::AllowLoopback)
                .map_err(|err| HostError::InvalidInput(format!("download host blocked: {err}")))?;
        }
        Host::Ipv6(ip) => {
            check_ip_allowed(std::net::IpAddr::V6(ip), IpFilterPolicy::AllowLoopback)
                .map_err(|err| HostError::InvalidInput(format!("download host blocked: {err}")))?;
        }
        Host::Domain(domain) => {
            if domain.trim().is_empty() {
                return Err(HostError::InvalidInput(
                    "download url host must be non-empty".to_owned(),
                ));
            }
        }
    }
    Ok(())
}

async fn maybe_hash_completed(event: &DownloadProgressEvent) -> Option<String> {
    if event.state != DownloadState::Completed || event.dest_path.is_empty() {
        return None;
    }
    let path = event.dest_path.clone();
    tokio::task::spawn_blocking(move || sha256_file_hex(Path::new(&path)))
        .await
        .ok()
        .flatten()
}

fn sha256_file_hex(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Context::new(&SHA256);
    let mut buf = [0u8; HASH_READ_CHUNK_BYTES];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(encode_hex(hasher.finish().as_ref()))
}
