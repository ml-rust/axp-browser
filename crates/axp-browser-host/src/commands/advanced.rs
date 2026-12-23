//! Authoritative read commands for frames, DevTools telemetry, diagnostics, and extensions.

use axp_browser_proto::DevToolsSnapshot;
use axp_browser_sandbox::sandbox_enforcement_tier;
use serde::{Deserialize, Serialize};

use crate::adapter::EngineAdapter;
use crate::commands::envelope::BrowserCommandService;
use crate::commands::presentation::PresentationMode;
use crate::error::HostError;

/// Authoritative summary of one live frame in the host-owned [`crate::FrameTree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameSummary {
    /// Unique live frame identifier.
    pub frame_id: u64,
    /// Owning tab identifier.
    pub tab_id: u64,
    /// Parent frame identifier, or `None` for a tab's root frame.
    pub parent_frame_id: Option<u64>,
    /// Monotonic origin identifier bound to this frame's committed origin.
    pub origin_id: u64,
    /// Monotonic document epoch bumped on commit, replacement, or BFCache restore.
    pub document_epoch: u64,
}

/// Host runtime diagnostics summary derived from authoritative server state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticsSummary {
    /// Number of currently open live tabs.
    pub live_tab_count: usize,
    /// Number of live frames tracked in the host-owned frame tree.
    pub frame_count: usize,
    /// Active presentation mode label.
    pub presentation_mode: String,
    /// Sandbox enforcement mechanism label, when a sandbox report is present.
    pub sandbox_enforced_by: Option<String>,
    /// Granted sandbox enforcement tier label, when a sandbox report is present.
    pub sandbox_granted_tier: Option<String>,
}

/// Summary of a loaded extension registered in the host extension broker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionSummary {
    /// Unique validated extension identifier.
    pub id: String,
    /// Display identifier for the extension.
    pub name: String,
    /// Whether the extension is currently loaded and enabled in the broker.
    pub enabled: bool,
}

pub(crate) fn presentation_mode_label(mode: PresentationMode) -> &'static str {
    match mode {
        PresentationMode::HeadlessVirtual => "headless_virtual",
        PresentationMode::OffscreenAttached => "offscreen_attached",
        PresentationMode::GraphicalAttached => "graphical_attached",
    }
}

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// List authoritative live frames, optionally filtered to a single `tab_id`.
    pub fn list_frames(&self, tab_id: Option<u64>) -> Result<Vec<FrameSummary>, HostError> {
        let entries = self.state.list_frame_entries(tab_id)?;
        Ok(entries
            .into_iter()
            .map(|(frame_id, entry)| FrameSummary {
                frame_id,
                tab_id: entry.tab_id,
                parent_frame_id: entry.parent_frame_id,
                origin_id: entry.origin_id,
                document_epoch: entry.document_epoch,
            })
            .collect())
    }

    /// Query a live [`DevToolsSnapshot`] for the root frame of `tab_id`.
    pub async fn query_devtools(&self, tab_id: u64) -> Result<DevToolsSnapshot, HostError> {
        let snap = self
            .state
            .get_snapshot(tab_id)
            .ok_or(HostError::UnknownTab(tab_id))?;
        let snapshot = self
            .state
            .adapter()
            .query_devtools(snap.root_frame_id)
            .await?;
        self.state
            .record_devtools_snapshot(tab_id, snapshot.clone());
        Ok(snapshot)
    }

    /// Return a real-time [`DiagnosticsSummary`] from authoritative host state.
    pub async fn diagnostics_summary(&self) -> Result<DiagnosticsSummary, HostError> {
        let live_tab_count = self.state.list_snapshots().len();
        let frame_count = self.state.live_frame_count()?;
        let presentation_mode = presentation_mode_label(self.state.presentation_mode()).to_owned();
        let (sandbox_granted_tier, sandbox_enforced_by) = self
            .state
            .sandbox_report()
            .map(sandbox_enforcement_tier)
            .map(|(tier, enforced)| (Some(tier.to_owned()), Some(enforced.to_owned())))
            .unwrap_or((None, None));
        Ok(DiagnosticsSummary {
            live_tab_count,
            frame_count,
            presentation_mode,
            sandbox_enforced_by,
            sandbox_granted_tier,
        })
    }

    /// List loaded extensions from the host `HostSubsystems` broker.
    pub fn list_extensions(&self) -> Result<Vec<ExtensionSummary>, HostError> {
        #[cfg(feature = "ext")]
        {
            let broker = self
                .state
                .subsystems()
                .extensions()
                .lock()
                .map_err(|_| HostError::Server("extensions lock poisoned".to_owned()))?;
            Ok(broker
                .list_extensions()
                .into_iter()
                .map(|ext| {
                    let id = ext.id.as_str().to_owned();
                    ExtensionSummary {
                        name: id.clone(),
                        id,
                        enabled: true,
                    }
                })
                .collect())
        }
        #[cfg(not(feature = "ext"))]
        {
            Ok(Vec::new())
        }
    }
}
