//! Download manager wiring for the live desktop shell host.

use std::sync::Arc;

use axp_browser_host::{
    DownloadManager, DownloadManagerConfig, DownloadStore, resolve_default_download_dir,
};
use axp_browser_net::{IpFilterPolicy, NetworkClient, NetworkClientConfig};
use axp_browser_proto::{HostEvent, ShellControlCommand};
use tokio::sync::mpsc;

/// Active download manager and its outbound host-event stream for a desktop session.
pub(crate) struct DesktopDownloads {
    /// Host download manager handling lifecycle commands.
    pub manager: DownloadManager,
    /// Outbound [`HostEvent::DownloadUpdated`] stream forwarded to the viewer.
    pub event_rx: mpsc::Receiver<HostEvent>,
}

/// Construct a [`DesktopDownloads`] instance using the default download directory
/// and an in-memory download store.
pub(crate) fn create_desktop_downloads(allow_loopback: bool) -> Result<DesktopDownloads, String> {
    let download_dir = resolve_default_download_dir(None);
    let config = DownloadManagerConfig {
        download_dir,
        ..DownloadManagerConfig::default()
    };
    let store =
        DownloadStore::in_memory().map_err(|err| format!("download store init failed: {err}"))?;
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
