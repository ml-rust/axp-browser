//! Download manager wiring for the live desktop shell host.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axp_browser_host::{DownloadManager, RELEASE_PUBLIC_KEYS, UpdateClient, UpdateClientConfig};
use axp_browser_net::{IpFilterPolicy, NetworkClient, NetworkClientConfig, NetworkRequest};
use axp_browser_proto::{BrowserSettings, HostEvent, ShellControlCommand};
use tokio::sync::{Mutex, mpsc};

/// Cloneable handle for running download-interception HEAD probes on background tasks.
#[derive(Clone)]
pub(crate) struct DesktopDownloadProbe {
    pub(crate) manager: Arc<Mutex<DownloadManager>>,
    pub(crate) client: Arc<NetworkClient>,
}

impl DesktopDownloads {
    /// Clone the sendable handles needed for background download-interception probes.
    pub(crate) fn probe_handle(&self) -> DesktopDownloadProbe {
        DesktopDownloadProbe {
            manager: Arc::clone(&self.manager),
            client: Arc::clone(&self.client),
        }
    }
}

/// Active host-backed download manager handle and outbound host-event stream for a desktop session.
pub struct DesktopDownloads {
    /// Authoritative host download manager handling lifecycle commands.
    pub manager: Arc<Mutex<DownloadManager>>,
    /// Network client used for lightweight HEAD download-interception probes.
    pub client: Arc<NetworkClient>,
    /// Outbound [`HostEvent`] sender cloned for background subsystems (e.g. updater, crashes).
    pub event_tx: mpsc::Sender<HostEvent>,
    /// Outbound [`HostEvent`] stream forwarded to the viewer.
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

/// Construct a [`DesktopDownloads`] handle sharing the host's authoritative [`DownloadManager`].
#[cfg(test)]
pub(crate) fn create_host_backed_downloads(
    manager: Arc<Mutex<DownloadManager>>,
    allow_loopback: bool,
) -> Result<DesktopDownloads, String> {
    let (event_tx, event_rx) = mpsc::channel(64);
    create_host_backed_downloads_with_events(manager, allow_loopback, event_tx, event_rx)
}

/// Construct a [`DesktopDownloads`] handle using a caller-supplied [`HostEvent`] channel pair.
pub(crate) fn create_host_backed_downloads_with_events(
    manager: Arc<Mutex<DownloadManager>>,
    allow_loopback: bool,
    event_tx: mpsc::Sender<HostEvent>,
    event_rx: mpsc::Receiver<HostEvent>,
) -> Result<DesktopDownloads, String> {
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
    manager: &Arc<Mutex<DownloadManager>>,
) -> bool {
    if !matches!(
        cmd,
        ShellControlCommand::PauseDownload { .. }
            | ShellControlCommand::ResumeDownload { .. }
            | ShellControlCommand::CancelDownload { .. }
            | ShellControlCommand::RetryDownload { .. }
            | ShellControlCommand::ClearDownloads
            | ShellControlCommand::OpenDownloadFolder { .. }
    ) {
        return false;
    }
    if let ShellControlCommand::OpenDownloadFolder { id } = cmd {
        open_download_folder(*id, manager).await;
        return true;
    }
    let guard = manager.lock().await;
    let res = match cmd {
        ShellControlCommand::PauseDownload { id } => guard.pause(*id).await,
        ShellControlCommand::ResumeDownload { id } => guard.resume(*id).await,
        ShellControlCommand::CancelDownload { id } => guard.cancel(*id).await,
        ShellControlCommand::RetryDownload { id } => guard.retry(*id).await,
        ShellControlCommand::ClearDownloads => guard.clear_finished().await,
        _ => return false,
    };
    drop(guard);
    if let Err(err) = res {
        eprintln!("axp-browser desktop: download command {cmd:?} failed: {err}");
    }
    true
}

async fn open_download_folder(id: u64, manager: &Arc<Mutex<DownloadManager>>) {
    let items = manager.lock().await.list().await;
    let Some(item) = items.into_iter().find(|d| d.id == id) else {
        return;
    };
    let dest = PathBuf::from(&item.dest_path);
    let Some(parent) = dest.parent() else {
        return;
    };
    if axp_browser_proto::check_path_not_symlink(parent).is_err() || !parent.is_dir() {
        return;
    }
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };
    if let Err(err) = std::process::Command::new(opener).arg(parent).spawn() {
        eprintln!("axp-browser desktop: open download folder failed: {err}");
    }
}

/// Apply a staged update archive in `updates_dir` if one is present.
pub(crate) async fn apply_pending_update_if_staged(profile_dir: Option<&Path>) {
    let updates_dir = profile_dir
        .map(|d| d.join("updates"))
        .unwrap_or_else(|| std::env::temp_dir().join("axp-browser-updates"));
    let res = tokio::task::spawn_blocking(move || apply_staged_update_sync(&updates_dir)).await;
    match res {
        Ok(Ok(true)) => eprintln!("axp-browser desktop: staged update applied"),
        Ok(Ok(false)) => {}
        Ok(Err(err)) => eprintln!("axp-browser desktop: staged update apply failed: {err}"),
        Err(err) => eprintln!("axp-browser desktop: staged update task failed: {err}"),
    }
}

fn apply_staged_update_sync(updates_dir: &Path) -> Result<bool, String> {
    let Ok(entries) = std::fs::read_dir(updates_dir) else {
        return Ok(false);
    };
    let Some(archive) = entries.flatten().map(|e| e.path()).find(|p| {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        p.is_file() && (name.ends_with(".tar.gz") || name.ends_with(".zip"))
    }) else {
        return Ok(false);
    };
    let staging = updates_dir.join("extracted");
    let _ = std::fs::remove_dir_all(&staging);
    const MAX_BYTES: u64 = 512 * 1024 * 1024;
    const MAX_FILES: usize = 64;
    let is_zip = archive
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(".zip"));
    let extracted = if is_zip {
        axp_browser_host::extract_zip_safe(&archive, &staging, MAX_BYTES, MAX_FILES)
    } else {
        axp_browser_host::extract_tar_gz_safe(&archive, &staging, MAX_BYTES, MAX_FILES)
    }
    .map_err(|err| err.to_string())?;
    let bin_name = if cfg!(target_os = "windows") {
        "axp-browser.exe"
    } else {
        "axp-browser"
    };
    let Some(extracted_bin) = extracted
        .into_iter()
        .find(|p| p.file_name().and_then(|n| n.to_str()) == Some(bin_name))
    else {
        return Err(format!("staged archive missing {bin_name}"));
    };
    let current_exe = std::env::current_exe().map_err(|err| err.to_string())?;
    axp_browser_host::apply_staged_binary(&extracted_bin, &current_exe)
        .map_err(|err| err.to_string())?;
    Ok(true)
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
    let res = downloads
        .manager
        .lock()
        .await
        .start_download(url, None)
        .await;
    match res {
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
pub(crate) async fn check_http_download_intercept_probe(
    probe: &DesktopDownloadProbe,
    url: &str,
) -> Option<u64> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return None;
    }
    let req = NetworkRequest::head(url);
    let resp = tokio::time::timeout(std::time::Duration::from_secs(2), probe.client.send(req))
        .await
        .ok()?
        .ok()?;
    if !(200..300).contains(&resp.status) {
        return None;
    }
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
    if !axp_browser_net::should_trigger_download(content_disposition, content_type) {
        return None;
    }
    match probe.manager.lock().await.start_download(url, None).await {
        Ok(id) => Some(id),
        Err(err) => {
            eprintln!("axp-browser desktop: navigation download start({url}) failed: {err}");
            None
        }
    }
}

/// Probe an `http://` or `https://` navigation URL with a lightweight `HEAD` request and start a
/// download if the response headers indicate an attachment or non-renderable file.
#[cfg(test)]
pub(crate) async fn check_http_download_intercept(
    downloads: &DesktopDownloads,
    url: &str,
) -> Option<u64> {
    check_http_download_intercept_probe(&downloads.probe_handle(), url).await
}

pub(crate) fn open_desktop_cookie_and_storage(
    profile_dir: Option<&Path>,
    profile_id: &str,
) -> (
    Arc<std::sync::Mutex<axp_browser_net::CookieJar>>,
    Option<Arc<axp_browser_net::PartitionedStorage>>,
) {
    let Some(dir) = profile_dir else {
        return (
            Arc::new(std::sync::Mutex::new(axp_browser_net::CookieJar::new())),
            None,
        );
    };
    let cookies_path = dir.join("cookies.redb");
    let jar = match axp_browser_net::CookieJar::open_persistent(&cookies_path, profile_id) {
        Ok(jar) => jar,
        Err(err) => {
            eprintln!(
                "axp-browser desktop: failed to open persistent cookie jar at {}: {err}; falling back to in-memory",
                cookies_path.display()
            );
            axp_browser_net::CookieJar::new()
        }
    };
    let storage_path = dir.join("webstorage.redb");
    let storage = match axp_browser_net::PartitionedStorage::open(&storage_path) {
        Ok(storage) => Some(Arc::new(storage)),
        Err(err) => {
            eprintln!(
                "axp-browser desktop: failed to open persistent web storage at {}: {err}; web storage disabled",
                storage_path.display()
            );
            None
        }
    };
    (Arc::new(std::sync::Mutex::new(jar)), storage)
}

pub(crate) fn open_desktop_durable_store(
    profile_dir: Option<&Path>,
) -> Option<Arc<axp_browser_host::BrowserStore>> {
    profile_dir.and_then(|dir| {
        let session_store_path = dir.join("session.redb");
        match axp_browser_host::BrowserStore::open(&session_store_path) {
            Ok(store) => Some(Arc::new(store)),
            Err(err) => {
                eprintln!(
                    "axp-browser desktop: failed to open durable session store at {}: {err}; falling back to in-memory",
                    session_store_path.display()
                );
                None
            }
        }
    })
}

pub(crate) fn build_desktop_options(
    profile_dir: Option<&Path>,
    profile_id: &str,
    allow_loopback: bool,
    event_tx: &mpsc::Sender<HostEvent>,
) -> axp_browser_host::BrowserServerOptions {
    axp_browser_host::BrowserServerOptions {
        durable_store: open_desktop_durable_store(profile_dir),
        artifact_dir: profile_dir.map(|dir| dir.join("artifacts")),
        state_dir: profile_dir.map(|dir| dir.join("axp-state")),
        default_profile_id: profile_id.to_owned(),
        allow_loopback_downloads: allow_loopback,
        chrome_frame_renderer: Some(crate::shell_chrome_renderer::shell_chrome_frame_renderer()),
        download_event_tx: Some(event_tx.clone()),
        ..axp_browser_host::BrowserServerOptions::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_head_server_status(status: &'static str, headers: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let resp = format!("HTTP/1.1 {status}\r\n{headers}Connection: close\r\n\r\n");
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });
        format!("http://{addr}/sample.bin")
    }

    async fn spawn_head_server(headers: &'static str) -> String {
        spawn_head_server_status("200 OK", headers).await
    }

    fn test_downloads(dir: &Path) -> DesktopDownloads {
        let store = axp_browser_host::DownloadStore::in_memory().expect("store");
        let client = Arc::new(
            NetworkClient::new(NetworkClientConfig {
                ip_policy: IpFilterPolicy::AllowLoopback,
                ..NetworkClientConfig::default()
            })
            .expect("client"),
        );
        let (event_tx, event_rx) = mpsc::channel(16);
        let config = axp_browser_host::DownloadManagerConfig {
            download_dir: dir.to_path_buf(),
            ..axp_browser_host::DownloadManagerConfig::default()
        };
        let manager = Arc::new(Mutex::new(DownloadManager::new(
            config,
            store,
            Arc::clone(&client),
            event_tx.clone(),
        )));
        DesktopDownloads {
            manager,
            client,
            event_tx,
            event_rx,
        }
    }

    #[tokio::test]
    async fn head_intercepts_attachment_and_skips_html() {
        let dir =
            std::env::temp_dir().join(format!("axp-desktop-downloads-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let dl = test_downloads(&dir);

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

    #[tokio::test]
    async fn head_skips_non_2xx_error_responses() {
        let dir =
            std::env::temp_dir().join(format!("axp-desktop-dl-err-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let dl = test_downloads(&dir);

        let not_found = spawn_head_server_status(
            "404 Not Found",
            "Content-Type: application/octet-stream\r\n",
        )
        .await;
        assert_eq!(check_http_download_intercept(&dl, &not_found).await, None);

        let server_err = spawn_head_server_status(
            "500 Internal Server Error",
            "Content-Type: application/octet-stream\r\n",
        )
        .await;
        assert_eq!(check_http_download_intercept(&dl, &server_err).await, None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
