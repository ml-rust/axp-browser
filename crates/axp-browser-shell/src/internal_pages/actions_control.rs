//! Mapping of internal-page hit targets to privileged [`ShellControlCommand`] values.

use axp_browser_proto::{ShellControlCommand, ShieldMode};

use crate::model::ShellState;

use super::actions::{InternalHitTarget, ZOOM_MAX, ZOOM_MIN, ZOOM_STEP};
use super::sync_settings::SyncBackendOption;

/// Map an [`InternalHitTarget`] to a privileged [`ShellControlCommand`], if applicable.
#[must_use]
pub fn control_command_for_internal_target(
    state: &ShellState,
    target: &InternalHitTarget,
) -> Option<ShellControlCommand> {
    match target {
        InternalHitTarget::PauseDownload(id) => {
            Some(ShellControlCommand::PauseDownload { id: *id })
        }
        InternalHitTarget::ResumeDownload(id) => {
            Some(ShellControlCommand::ResumeDownload { id: *id })
        }
        InternalHitTarget::CancelDownload(id) => {
            Some(ShellControlCommand::CancelDownload { id: *id })
        }
        InternalHitTarget::RetryDownload(id) => {
            Some(ShellControlCommand::RetryDownload { id: *id })
        }
        InternalHitTarget::ClearFinishedDownloads => Some(ShellControlCommand::ClearDownloads),
        InternalHitTarget::RevokeSitePermission(idx) => {
            let e = state.stored_permissions.get(*idx)?;
            Some(ShellControlCommand::RevokePermission {
                top_site: e.top_site.clone(),
                origin: e.origin.clone(),
                kind: e.kind,
            })
        }
        InternalHitTarget::ClearSitePermissions => Some(ShellControlCommand::ClearPermissions),
        InternalHitTarget::OpenDownloadFolder(id) => {
            Some(ShellControlCommand::OpenDownloadFolder { id: *id })
        }
        InternalHitTarget::DeleteCrashReport(idx) => {
            let r = state.crash_reports.get(*idx)?;
            Some(ShellControlCommand::DeleteCrashReport {
                report_id: r.report_id.clone(),
            })
        }
        InternalHitTarget::ClearCrashReports => Some(ShellControlCommand::ClearCrashReports),
        InternalHitTarget::ToggleSyncEnabled => {
            sync_configure_cmd(!state.sync_ui.enabled, state.sync_ui.backend)
        }
        InternalHitTarget::SelectSyncBackend(b) => sync_configure_cmd(state.sync_ui.enabled, *b),
        InternalHitTarget::SyncNow => Some(ShellControlCommand::SyncTrigger),
        InternalHitTarget::ToggleExtensionEnabled(idx) => {
            let ext = state.extensions.get(*idx)?;
            Some(ShellControlCommand::ExtensionSetEnabled {
                id: ext.id.clone(),
                enabled: !ext.enabled,
            })
        }
        InternalHitTarget::AgentPause => agent_ctrl("pause"),
        InternalHitTarget::AgentResume => agent_ctrl("resume"),
        InternalHitTarget::AgentTakeover => agent_ctrl("takeover"),
        InternalHitTarget::AgentDisconnect => agent_ctrl("disconnect"),
        other => settings_control_command_for_target(state, other),
    }
}

fn sync_configure_cmd(enabled: bool, backend: SyncBackendOption) -> Option<ShellControlCommand> {
    Some(ShellControlCommand::SyncConfigure {
        enabled,
        backend: sync_backend_id(backend).to_owned(),
        endpoint: None,
        token_ref: None,
        allow_loopback_http: false,
    })
}

fn agent_ctrl(action: &str) -> Option<ShellControlCommand> {
    Some(ShellControlCommand::AgentControl {
        action: action.to_owned(),
    })
}

const fn sync_backend_id(backend: SyncBackendOption) -> &'static str {
    match backend {
        SyncBackendOption::LocalDir => "local_dir",
        SyncBackendOption::WebDav => "webdav",
        SyncBackendOption::Http => "http",
        SyncBackendOption::LanPairing => "lan_pairing",
    }
}

fn settings_control_command_for_target(
    state: &ShellState,
    target: &InternalHitTarget,
) -> Option<ShellControlCommand> {
    let s = &state.settings;
    let (key, value) = match target {
        InternalHitTarget::SelectSearchEngine(e) => ("search_engine".to_owned(), format!("{e:?}")),
        InternalHitTarget::ToggleSearchSuggestions => (
            "search_suggestions".to_owned(),
            (!s.search_suggestions).to_string(),
        ),
        InternalHitTarget::SelectLayout(l) => ("layout".to_owned(), format!("{l:?}")),
        InternalHitTarget::SelectAccent([r, g, b]) => {
            ("accent_rgb".to_owned(), format!("#{r:02x}{g:02x}{b:02x}"))
        }
        InternalHitTarget::ToggleShield => {
            let next = if s.content_blocking.shield_mode == ShieldMode::Off {
                "Standard"
            } else {
                "Off"
            };
            ("shield_mode".to_owned(), next.to_owned())
        }
        InternalHitTarget::ToggleCheckForUpdates => (
            "check_for_updates".to_owned(),
            (!s.check_for_updates).to_string(),
        ),
        InternalHitTarget::SelectTheme(t) => ("theme".to_owned(), format!("{t:?}")),
        InternalHitTarget::ZoomOut => (
            "default_zoom_percent".to_owned(),
            s.clamped_zoom()
                .saturating_sub(ZOOM_STEP)
                .max(ZOOM_MIN)
                .to_string(),
        ),
        InternalHitTarget::ZoomIn => (
            "default_zoom_percent".to_owned(),
            s.clamped_zoom()
                .saturating_add(ZOOM_STEP)
                .min(ZOOM_MAX)
                .to_string(),
        ),
        InternalHitTarget::ToggleFilterList(list) => {
            let enabled = !s.content_blocking.enabled_lists.contains(list);
            (format!("filter_list.{list:?}"), enabled.to_string())
        }
        InternalHitTarget::ToggleAskDownloadLocation => (
            "ask_download_location".to_owned(),
            (!s.ask_download_location).to_string(),
        ),
        _ => return None,
    };
    Some(ShellControlCommand::SettingsUpdate { key, value })
}
