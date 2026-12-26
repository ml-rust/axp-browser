//! Server wiring options including fail-closed MCP edge authentication settings.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axp_browser_net::{
    IpFilterPolicy, NetworkClient, NetworkClientConfig, TransferBroker, TransferLimits,
};
use axp_browser_proto::HostEvent;
use axp_browser_sandbox::SandboxReport;
use axp_browser_store::BrowserStore;

use crate::downloads::{DownloadManager, DownloadManagerConfig, DownloadStore};
use crate::error::HostError;
use crate::profile_registry::ProfileRegistry;
use crate::receipts::ReceiptLedger;

pub(super) struct StorageBundle {
    pub(super) transfer_broker: TransferBroker,
    pub(super) upload_root: PathBuf,
    pub(super) download_dir: PathBuf,
    pub(super) crashes_dir: PathBuf,
    pub(super) artifact_store: axp_core::ArtifactStore,
}

pub(super) fn init_storage_bundle(
    transfer_root: Option<PathBuf>,
    state_dir: Option<&Path>,
    artifact_dir: Option<PathBuf>,
    create_dir: fn(&Path) -> Result<(), HostError>,
    default_root: fn() -> Result<PathBuf, HostError>,
) -> Result<StorageBundle, HostError> {
    let transfer_dir = match transfer_root {
        Some(root) => {
            create_dir(&root)?;
            root
        }
        None => default_root()?,
    };
    let upload_root = transfer_dir.join("uploads");
    create_dir(&upload_root)?;
    let download_dir = transfer_dir.join("downloads");
    let crashes_dir = state_dir.unwrap_or(transfer_dir.as_path()).join("crashes");
    let transfer_broker = TransferBroker::new(transfer_dir, TransferLimits::default())
        .map_err(|err| HostError::Storage(err.to_string()))?;
    let artifact_store = match artifact_dir {
        Some(dir) => axp_core::ArtifactStore::on_disk(dir, axp_core::DEFAULT_ARTIFACT_MAX_BYTES)
            .map_err(|err| HostError::Storage(err.to_string()))?,
        None => axp_core::ArtifactStore::new(),
    };
    Ok(StorageBundle {
        transfer_broker,
        upload_root,
        download_dir,
        crashes_dir,
        artifact_store,
    })
}

pub(super) fn init_download_manager(
    download_dir: PathBuf,
    state_dir: Option<&Path>,
    allow_loopback: bool,
    download_event_tx: Option<tokio::sync::mpsc::Sender<HostEvent>>,
) -> Result<DownloadManager, HostError> {
    let dl_store = match state_dir {
        Some(dir) => {
            std::fs::create_dir_all(dir).map_err(|err| {
                HostError::Storage(format!(
                    "create download state dir {}: {err}",
                    dir.display()
                ))
            })?;
            let db_path = dir.join("downloads.redb");
            match DownloadStore::open(&db_path) {
                Ok(store) => store,
                Err(err) => {
                    eprintln!(
                        "axp-browser-host: failed to open persistent download store at {}: {err}; falling back to in-memory",
                        db_path.display()
                    );
                    DownloadStore::in_memory()?
                }
            }
        }
        None => DownloadStore::in_memory()?,
    };
    let ip_policy = if allow_loopback {
        IpFilterPolicy::AllowLoopback
    } else {
        IpFilterPolicy::PublicOnly
    };
    let dl_client = Arc::new(
        NetworkClient::new(NetworkClientConfig {
            ip_policy,
            ..NetworkClientConfig::default()
        })
        .map_err(|err| HostError::Server(format!("init download client: {err}")))?,
    );
    let dl_event_tx = match download_event_tx {
        Some(tx) => tx,
        None => {
            let (tx, _rx) = tokio::sync::mpsc::channel(64);
            tx
        }
    };
    Ok(DownloadManager::new(
        DownloadManagerConfig {
            download_dir,
            ..DownloadManagerConfig::default()
        },
        dl_store,
        dl_client,
        dl_event_tx,
    ))
}

/// Opaque owned RAII token returned by [`CapturePermitGate::try_acquire_permit`].
pub type CapturePermitToken = Box<dyn Send + Sync>;

/// Host-side gate enforcing bounded offscreen capture concurrency without
/// coupling `axp-browser-host` directly to `axp-browser-offscreen`.
pub trait CapturePermitGate: Send + Sync {
    /// Attempt to acquire a capture permit without blocking.
    fn try_acquire_permit(&self) -> Result<CapturePermitToken, crate::HostError>;
}

/// Input snapshot passed to [`ChromeFrameRenderer::render_chrome_frame`].
#[derive(Debug)]
pub struct ChromeFrameRenderRequest<'a> {
    /// Target output width in physical pixels.
    pub width: u32,
    /// Target output height in physical pixels.
    pub height: u32,
    /// HiDPI scale factor applied when painting chrome (`1.0` for standard density).
    pub scale: f32,
    /// Whether the active webpage or internal page content area should be painted
    /// (`true` for `--target window`, `false` for `--target chrome`).
    pub include_web_pane: bool,
    /// Window-independent chrome layout description populated from live host state.
    pub layout_input: &'a axp_browser_ui::LayoutInput,
    /// Optional active webpage RGBA8 buffer (`(width, height, rgba)`) to blit into the
    /// real content pane rectangle (`None` for `--target chrome` or internal `browsr://*` pages).
    pub web_pane: Option<(u32, u32, &'a [u8])>,
}

/// Host-side chrome frame renderer allowing `axp-browser-bin` (when built with `desktop`)
/// to supply the real `axp-browser-shell` vector chrome painter without coupling
/// `axp-browser-host` directly to `axp-browser-shell`.
pub trait ChromeFrameRenderer: Send + Sync {
    /// Render the full browser chrome (and optional active webpage pane) into a row-major
    /// RGBA8 buffer of length `req.width * req.height * 4`.
    fn render_chrome_frame(&self, req: &ChromeFrameRenderRequest<'_>)
    -> Result<Vec<u8>, HostError>;
}

/// Optional host wiring overrides for [`crate::BrowserServerState::with_options`].
pub struct BrowserServerOptions {
    /// Optional durable action receipt ledger. Defaults to an in-memory ledger.
    pub receipts: Option<Arc<ReceiptLedger>>,
    /// Optional durable `redb` session, tab, and undo store.
    pub durable_store: Option<Arc<BrowserStore>>,
    /// Optional directory for persistent on-disk `ArtifactStore` payloads.
    pub artifact_dir: Option<PathBuf>,
    /// Optional directory root for staged downloads and uploads. Defaults to a temp directory.
    pub transfer_root: Option<PathBuf>,
    /// Optional persistent state directory for AXP runtime session durability.
    pub state_dir: Option<PathBuf>,
    /// Default profile identifier validated against `[a-z0-9_-]{1,64}`. Defaults to `"default"`.
    pub default_profile_id: String,
    /// Optional shared [`ProfileRegistry`] for multi-profile container resolution.
    pub profile_registry: Option<Arc<ProfileRegistry>>,
    /// Optional renderer [`SandboxReport`] surfaced under `state://browser/tabs/{tab_id}/metrics`.
    pub sandbox_report: Option<SandboxReport>,
    /// Enforce fail-closed [`crate::AgentGrantBroker`] checks on agent provider handlers.
    pub enforce_agent_grants: bool,
    /// Enable the AXP-maintained MCP compatibility edge (requires `mcp_bootstrap_token`).
    pub mcp_edge: bool,
    /// Bearer bootstrap token required when `mcp_edge` is enabled (never logged or formatted).
    pub mcp_bootstrap_token: Option<String>,
    /// Allow loopback HTTP downloads (for local fixtures/testing).
    pub allow_loopback_downloads: bool,
    /// Optional capture permit gate bounding concurrent `browser.capture` operations.
    pub capture_permit_gate: Option<Arc<dyn CapturePermitGate>>,
    /// Optional real chrome frame renderer (e.g. `axp-browser-shell` vector painter).
    pub chrome_frame_renderer: Option<Arc<dyn ChromeFrameRenderer>>,
    /// Redact chrome sensitive rectangles (such as the omnibox) during `browser.capture`.
    ///
    /// Defaults to `true` (fail-closed for agent sessions). Only direct human-invoked CLI
    /// screenshots set this to `false` while still redacting webpage sensitive rects.
    pub redact_chrome_sensitive_rects: bool,
    /// Render the agent takeover banner when a tab is owned by an agent.
    ///
    /// Defaults to `true`. Direct human-invoked CLI screenshots set this to `false`.
    pub show_agent_takeover_banner: bool,
    /// Optional outbound [`HostEvent`] channel receiving download lifecycle updates.
    pub download_event_tx: Option<tokio::sync::mpsc::Sender<HostEvent>>,
}

impl Default for BrowserServerOptions {
    fn default() -> Self {
        Self::production()
    }
}

impl BrowserServerOptions {
    /// Construct production server options with fail-closed agent grant enforcement enabled.
    #[must_use]
    pub fn production() -> Self {
        Self {
            receipts: None,
            durable_store: None,
            artifact_dir: None,
            transfer_root: None,
            state_dir: None,
            default_profile_id: "default".to_owned(),
            profile_registry: None,
            sandbox_report: None,
            enforce_agent_grants: true,
            mcp_edge: false,
            mcp_bootstrap_token: None,
            allow_loopback_downloads: false,
            capture_permit_gate: None,
            chrome_frame_renderer: None,
            redact_chrome_sensitive_rects: true,
            show_agent_takeover_banner: true,
            download_event_tx: None,
        }
    }

    /// Construct server options with agent grant enforcement disabled.
    ///
    /// Intended strictly for tests and local benchmarks that intentionally bypass grant checks.
    #[must_use]
    pub fn insecure_for_tests() -> Self {
        Self {
            enforce_agent_grants: false,
            ..Self::production()
        }
    }
}

impl std::fmt::Debug for BrowserServerOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserServerOptions")
            .field("has_receipts", &self.receipts.is_some())
            .field("has_durable_store", &self.durable_store.is_some())
            .field("artifact_dir", &self.artifact_dir)
            .field("transfer_root", &self.transfer_root)
            .field("state_dir", &self.state_dir)
            .field("default_profile_id", &self.default_profile_id)
            .field("has_profile_registry", &self.profile_registry.is_some())
            .field("has_sandbox_report", &self.sandbox_report.is_some())
            .field("enforce_agent_grants", &self.enforce_agent_grants)
            .field("mcp_edge", &self.mcp_edge)
            .field(
                "has_mcp_bootstrap_token",
                &self.mcp_bootstrap_token.is_some(),
            )
            .field("allow_loopback_downloads", &self.allow_loopback_downloads)
            .field(
                "has_capture_permit_gate",
                &self.capture_permit_gate.is_some(),
            )
            .field(
                "has_chrome_frame_renderer",
                &self.chrome_frame_renderer.is_some(),
            )
            .field(
                "redact_chrome_sensitive_rects",
                &self.redact_chrome_sensitive_rects,
            )
            .field(
                "show_agent_takeover_banner",
                &self.show_agent_takeover_banner,
            )
            .field("has_download_event_tx", &self.download_event_tx.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::BrowserServerOptions;

    #[test]
    fn default_and_production_enforce_agent_grants() {
        assert!(BrowserServerOptions::default().enforce_agent_grants);
        assert!(BrowserServerOptions::production().enforce_agent_grants);
        assert!(!BrowserServerOptions::insecure_for_tests().enforce_agent_grants);
        assert!(!BrowserServerOptions::default().allow_loopback_downloads);
        assert!(!BrowserServerOptions::production().allow_loopback_downloads);
    }
}
