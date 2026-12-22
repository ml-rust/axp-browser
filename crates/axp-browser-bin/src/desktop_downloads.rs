//! Download manager wiring for the live desktop shell host.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axp_browser_host::{
    DownloadManager, DownloadManagerConfig, DownloadStore, resolve_default_download_dir,
};
use axp_browser_net::{IpFilterPolicy, NetworkClient, NetworkClientConfig};
use axp_browser_proto::{BrowserSettings, HostEvent, ShellControlCommand};
use tokio::sync::mpsc;

/// Active download manager and its outbound host-event stream for a desktop session.
pub struct DesktopDownloads {
    /// Host download manager handling lifecycle commands.
    pub manager: DownloadManager,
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
    let manager = DownloadManager::new(config, store, client, event_tx);
    Ok(DesktopDownloads { manager, event_rx })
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
