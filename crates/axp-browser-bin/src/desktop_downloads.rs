//! Download manager wiring for the live desktop shell host.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axp_browser_host::{
    DownloadManager, DownloadManagerConfig, DownloadStore, RELEASE_PUBLIC_KEYS, UpdateClient,
    UpdateClientConfig, resolve_default_download_dir,
};
use axp_browser_net::{IpFilterPolicy, NetworkClient, NetworkClientConfig, NetworkRequest};
use axp_browser_proto::{BrowserSettings, HostEvent, ShellControlCommand};
use tokio::sync::mpsc;

/// Active download manager and its outbound host-event stream for a desktop session.
pub struct DesktopDownloads {
    /// Host download manager handling lifecycle commands.
    pub manager: DownloadManager,
    /// Shared network client used for download transfers and HEAD interception probes.
    pub client: Arc<NetworkClient>,
    /// Outbound [`HostEvent`] sender cloned for background subsystems (e.g. updater).
    pub event_tx: mpsc::Sender<HostEvent>,
    /// Outbound [`HostEvent::DownloadUpdated`] stream forwarded to the viewer.
    pub event_rx: mpsc::Receiver<HostEvent>,
}

/// Resolve the desktop profile directory and persisted [`BrowserSettings`] for `profile_id`.
pub(crate) fn load_desktop_profile_and_settings(
    profile_id: &str,
) -> (Option<PathBuf>, BrowserSettings) {
    let data_dir = crate::panic_hook::default_crashes_dir(None)
        .parent()
        .map(PathBuf::from);
    match data_dir.as_deref() {
        Some(dir) => (
            crate::profile_storage::prepare_profile_storage(dir, profile_id)
                .ok()
                .map(|l| l.profile_dir),
            axp_browser_proto::load_settings(dir).unwrap_or_default(),
        ),
        None => (None, BrowserSettings::default()),
    }
}

/// Construct a [`DesktopDownloads`] instance using `settings` and a persistent
/// `<profile_dir>/downloads.redb` store (falling back to in-memory on `None` or error).
pub(crate) fn create_desktop_downloads(
    profile_dir: Option<&Path>,
    settings: &BrowserSettings,
    allow_loopback: bool,
) -> Result<DesktopDownloads, String> {
    let download_dir = resolve_default_download_dir(settings.download_dir.as_deref());
    let config = DownloadManagerConfig {
        download_dir,
        max_concurrent: settings.clamped_max_concurrent_downloads(),
        ..DownloadManagerConfig::default()
    };
    let store = match profile_dir {
        Some(dir) => match DownloadStore::open(&dir.join("downloads.redb")) {
            Ok(store) => store,
            Err(err) => {
                eprintln!(
                    "axp-browser desktop: persistent download store failed ({err}); falling back to in-memory"
                );
                DownloadStore::in_memory()
                    .map_err(|mem_err| format!("download store init failed: {mem_err}"))?
            }
        },
        None => DownloadStore::in_memory()
            .map_err(|err| format!("download store init failed: {err}"))?,
    };
    let net_config = NetworkClientConfig {
        ip_policy: if allow_loopback {
            IpFilterPolicy::AllowLoopback
        } else {
            IpFilterPolicy::PublicOnly
        },
        ..NetworkClientConfig::default()
    };
    let client = Arc::new(
        NetworkClient::new(net_config)
            .map_err(|err| format!("download network client init failed: {err}"))?,
    );
    let (event_tx, event_rx) = mpsc::channel(64);
    let manager = DownloadManager::new(config, store, Arc::clone(&client), event_tx.clone());
    Ok(DesktopDownloads {
        manager,
        client,
        event_tx,
        event_rx,
    })
}

/// Dispatch download lifecycle [`ShellControlCommand`] variants to `manager`.
///
/// Returns `true` when `cmd` was a download control command (whether it succeeded or logged an
/// error), or `false` if the caller should handle `cmd` otherwise.
pub(crate) async fn handle_download_control(
    cmd: &ShellControlCommand,
    manager: &DownloadManager,
) -> bool {
    let res = match cmd {
        ShellControlCommand::PauseDownload { id } => manager.pause(*id).await,
        ShellControlCommand::ResumeDownload { id } => manager.resume(*id).await,
        ShellControlCommand::CancelDownload { id } => manager.cancel(*id).await,
        ShellControlCommand::RetryDownload { id } => manager.retry(*id).await,
        ShellControlCommand::ClearDownloads => manager.clear_finished().await,
        _ => return false,
    };
    if let Err(err) = res {
        eprintln!("axp-browser desktop: download command {cmd:?} failed: {err}");
    }
    true
}

/// Intercept a navigation response whose headers indicate a file download rather than inline
/// rendering, starting it on `downloads.manager` and returning the assigned download ID.
pub async fn maybe_intercept_navigation_download(
    downloads: &DesktopDownloads,
    url: &str,
    content_disposition: Option<&str>,
    content_type: Option<&str>,
) -> Option<u64> {
    if !axp_browser_net::should_trigger_download(content_disposition, content_type) {
        return None;
    }
    match downloads.manager.start_download(url, None).await {
        Ok(id) => Some(id),
        Err(err) => {
            eprintln!("axp-browser desktop: navigation download start({url}) failed: {err}");
            None
        }
    }
}

fn parse_hex_key_32(hex: &str) -> Option<[u8; 32]> {
    let hex = hex.trim();
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let idx = i * 2;
        *slot = u8::from_str_radix(hex.get(idx..idx + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Spawn a background update check task if enabled and configured with a manifest URL and keyring.
///
/// Returns `None` immediately with zero network calls when `settings.check_for_updates` is `false`,
/// when `AXP_UPDATE_MANIFEST_URL` is unset/empty, or when no trusted signing keys are configured.
pub(crate) fn spawn_desktop_update_checker(
    settings: &BrowserSettings,
    profile_dir: Option<&Path>,
    event_tx: mpsc::Sender<HostEvent>,
) -> Option<tokio::task::JoinHandle<()>> {
    if !settings.check_for_updates {
        return None;
    }
    let manifest_url = std::env::var("AXP_UPDATE_MANIFEST_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    let mut public_keys: Vec<(String, [u8; 32])> = RELEASE_PUBLIC_KEYS
        .iter()
        .map(|(id, key)| ((*id).to_string(), *key))
        .collect();
    if let Ok(hex) = std::env::var("AXP_UPDATE_PUBKEY_HEX")
        && let Some(key) = parse_hex_key_32(&hex)
    {
        public_keys.push(("env".to_string(), key));
    }
    if public_keys.is_empty() {
        return None;
    }
    let updates_dir = profile_dir
        .map(|d| d.join("updates"))
        .unwrap_or_else(|| std::env::temp_dir().join("axp-browser-updates"));
    let config = UpdateClientConfig {
        updates_dir,
        manifest_url,
        public_keys,
    };
    let client = match UpdateClient::new(config) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("axp-browser desktop: update client init failed: {err}");
            return None;
        }
    };
    Some(tokio::spawn(async move {
        if let Err(err) = client
            .check_and_stage(env!("CARGO_PKG_VERSION"), "alpha", true, Some(&event_tx))
            .await
        {
            eprintln!("axp-browser desktop: update check failed: {err}");
        }
    }))
}

/// Probe an `http://` or `https://` navigation URL with a lightweight `HEAD` request and start a
/// download if the response headers indicate an attachment or non-renderable file.
pub(crate) async fn check_http_download_intercept(
    downloads: &DesktopDownloads,
    url: &str,
) -> Option<u64> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return None;
    }
    let req = NetworkRequest::head(url);
    let resp = downloads.client.send(req).await.ok()?;
    let content_disposition = resp
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-disposition"))
        .map(|(_, v)| v.as_str());
    let content_type = resp
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.as_str());
    maybe_intercept_navigation_download(downloads, url, content_disposition, content_type).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_head_server(headers: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let resp = format!("HTTP/1.1 200 OK\r\n{headers}Connection: close\r\n\r\n");
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });
        format!("http://{addr}/sample.bin")
    }

    #[tokio::test]
    async fn head_intercepts_attachment_and_skips_html() {
        let dir =
            std::env::temp_dir().join(format!("axp-desktop-downloads-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let settings = BrowserSettings {
            download_dir: Some(dir.to_string_lossy().into_owned()),
            ..BrowserSettings::default()
        };
        let dl = create_desktop_downloads(None, &settings, true).expect("downloads");

        let html_url = spawn_head_server("Content-Type: text/html; charset=utf-8\r\n").await;
        assert_eq!(check_http_download_intercept(&dl, &html_url).await, None);

        let bin_url = spawn_head_server(
            "Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"sample.bin\"\r\nContent-Length: 0\r\n",
        )
        .await;
        let id = check_http_download_intercept(&dl, &bin_url).await;
        assert!(id.is_some(), "expected attachment HEAD to start download");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
