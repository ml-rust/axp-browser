//! Mapping of internal-page hit targets to privileged [`ShellControlCommand`] values
//! and local fallback mutators for `browsr://` pages.

use axp_browser_proto::{DownloadState, ShellControlCommand, ShieldMode};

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
        InternalHitTarget::OpenDevTools => {
            Some(ShellControlCommand::SetDevToolsOpen { open: true })
        }
        InternalHitTarget::UpdateSetting { key, value } => {
            Some(ShellControlCommand::SettingsUpdate {
                key: key.clone(),
                value: value.clone(),
            })
        }
        InternalHitTarget::RemoveExtension(idx) => {
            let ext = state.extensions.get(*idx)?;
            Some(ShellControlCommand::ExtensionSetEnabled {
                id: ext.id.clone(),
                enabled: false,
            })
        }
        InternalHitTarget::RemoveBookmark(idx) => {
            let bm = state.bookmarks.get(*idx)?;
            Some(ShellControlCommand::SettingsUpdate {
                key: "bookmark.remove".to_owned(),
                value: bm.url.clone(),
            })
        }
        InternalHitTarget::SwitchProfile(idx) => switch_profile_cmd(state, *idx),
        InternalHitTarget::SwitchWorkspace(idx) => switch_workspace_cmd(state, *idx),
        InternalHitTarget::CloseTab(tab_id) => {
            Some(ShellControlCommand::CloseTab { tab_id: *tab_id })
        }
        InternalHitTarget::OpenDialog(_) | InternalHitTarget::FocusFilterInput => None,
        InternalHitTarget::NavigateUrl { url, .. } => {
            let tab_id = state.active_workspace().and_then(|w| w.active_tab_id)?;
            Some(ShellControlCommand::Navigate {
                tab_id,
                url: url.clone(),
            })
        }
        InternalHitTarget::GoBack => {
            let tab_id = state.active_workspace().and_then(|w| w.active_tab_id)?;
            Some(ShellControlCommand::Back { tab_id })
        }
        InternalHitTarget::OnboardingSkip | InternalHitTarget::StartBrowsing => {
            Some(ShellControlCommand::SettingsUpdate {
                key: "onboarding_completed".to_owned(),
                value: "true".to_owned(),
            })
        }
        InternalHitTarget::OnboardingNext => onboarding_next_control_command(state),
        other => settings_control_command_for_target(state, other),
    }
}

fn switch_profile_cmd(state: &ShellState, idx: usize) -> Option<ShellControlCommand> {
    let profile = state.profiles.get(idx)?;
    let workspace_id = state
        .route_nav
        .last_space_for(&profile.meta.id)
        .filter(|sid| profile.workspaces.iter().any(|w| w.id == *sid))
        .map_or_else(|| profile.active_workspace_id.clone(), str::to_owned);
    Some(ShellControlCommand::SwitchWorkspace {
        profile_id: profile.meta.id.clone(),
        workspace_id,
        tab_id: None,
    })
}

fn switch_workspace_cmd(state: &ShellState, idx: usize) -> Option<ShellControlCommand> {
    let ws = state.active_profile()?.workspaces.get(idx)?;
    Some(ShellControlCommand::SwitchWorkspace {
        profile_id: state.active_profile_id.clone(),
        workspace_id: ws.id.clone(),
        tab_id: ws.active_tab_id,
    })
}

fn onboarding_next_control_command(state: &ShellState) -> Option<ShellControlCommand> {
    let cur_idx = state
        .active_tab()
        .and_then(|t| super::actions::normalize_internal_route(&t.url))
        .and_then(super::onboarding::onboarding_step)
        .map_or(state.onboarding.step_index, |spec| spec.index);
    let last_idx = super::onboarding::ONBOARDING_ROUTES.len().saturating_sub(1);
    if cur_idx >= last_idx {
        Some(ShellControlCommand::SettingsUpdate {
            key: "onboarding_completed".to_owned(),
            value: "true".to_owned(),
        })
    } else {
        let next_route = super::onboarding::ONBOARDING_ROUTES
            .get(cur_idx.saturating_add(1))
            .copied()
            .unwrap_or("home");
        let tab_id = state.active_workspace().and_then(|w| w.active_tab_id)?;
        Some(ShellControlCommand::Navigate {
            tab_id,
            url: format!("browsr://{next_route}"),
        })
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

pub(super) fn apply_agent_action(state: &mut ShellState, target: InternalHitTarget) {
    match target {
        InternalHitTarget::AgentPause => state.agent_sessions.pause(),
        InternalHitTarget::AgentResume => state.agent_sessions.resume_approved(),
        InternalHitTarget::AgentTakeover => {
            let _new_generation = state.agent_sessions.take_over();
        }
        InternalHitTarget::AgentDisconnect => state.agent_sessions.disconnect(),
        _ => {}
    }
}

pub(super) fn apply_list_cleanup_action(state: &mut ShellState, target: InternalHitTarget) -> bool {
    match target {
        InternalHitTarget::ClearFinishedDownloads => {
            state.downloads.retain(|d| {
                !matches!(
                    d.state,
                    DownloadState::Completed
                        | DownloadState::Failed { .. }
                        | DownloadState::Canceled
                )
            });
            true
        }
        InternalHitTarget::RevokeSitePermission(idx) => {
            if idx < state.stored_permissions.len() {
                state.stored_permissions.remove(idx);
                true
            } else {
                false
            }
        }
        InternalHitTarget::ClearSitePermissions if !state.stored_permissions.is_empty() => {
            state.stored_permissions.clear();
            true
        }
        _ => false,
    }
}

pub(super) fn apply_settings_action(state: &mut ShellState, target: InternalHitTarget) {
    match target {
        InternalHitTarget::SelectSearchEngine(engine) => state.settings.search_engine = engine,
        InternalHitTarget::ToggleSearchSuggestions => {
            state.settings.search_suggestions = !state.settings.search_suggestions;
        }
        InternalHitTarget::SelectLayout(layout) => state.settings.layout = layout,
        InternalHitTarget::SelectAccent(rgb) => state.settings.accent_rgb = rgb,
        InternalHitTarget::ToggleShield => {
            state.settings.content_blocking.shield_mode =
                if state.settings.content_blocking.shield_mode == ShieldMode::Off {
                    ShieldMode::Standard
                } else {
                    ShieldMode::Off
                };
        }
        InternalHitTarget::ToggleCheckForUpdates => {
            state.settings.check_for_updates = !state.settings.check_for_updates;
        }
        InternalHitTarget::SelectTheme(theme) => state.settings.theme = theme,
        InternalHitTarget::ZoomOut => {
            let cur = state.settings.clamped_zoom();
            state.settings.default_zoom_percent = cur.saturating_sub(ZOOM_STEP).max(ZOOM_MIN);
        }
        InternalHitTarget::ZoomIn => {
            let cur = state.settings.clamped_zoom();
            state.settings.default_zoom_percent = cur.saturating_add(ZOOM_STEP).min(ZOOM_MAX);
        }
        InternalHitTarget::ToggleFilterList(list) => {
            let lists = &mut state.settings.content_blocking.enabled_lists;
            if let Some(pos) = lists.iter().position(|item| *item == list) {
                lists.remove(pos);
            } else {
                lists.push(list);
            }
        }
        InternalHitTarget::ToggleAskDownloadLocation => {
            state.settings.ask_download_location = !state.settings.ask_download_location;
        }
        _ => {}
    }
}

pub(super) fn apply_diagnostics_action(state: &mut ShellState, target: InternalHitTarget) -> bool {
    match target {
        InternalHitTarget::DeleteCrashReport(idx) => {
            if idx < state.crash_reports.len() {
                state.crash_reports.remove(idx);
                true
            } else {
                false
            }
        }
        InternalHitTarget::ClearCrashReports => {
            if !state.crash_reports.is_empty() {
                state.crash_reports.clear();
                true
            } else {
                false
            }
        }
        InternalHitTarget::SelectReportCategory(cat) => {
            state.report_site_category = cat;
            true
        }
        _ => false,
    }
}

pub(super) fn apply_sync_action(state: &mut ShellState, target: InternalHitTarget) {
    match target {
        InternalHitTarget::ToggleSyncEnabled => {
            state.sync_ui.enabled = !state.sync_ui.enabled;
            state.sync_ui.status_text = if state.sync_ui.enabled {
                "Ready to sync".to_owned()
            } else {
                "Disabled (local only)".to_owned()
            };
        }
        InternalHitTarget::SelectSyncBackend(backend) => {
            state.sync_ui.backend = backend;
        }
        InternalHitTarget::SyncNow => {
            if state.sync_ui.enabled {
                state.sync_ui.status_text = "Sync requested".to_owned();
            } else {
                state.sync_ui.status_text = "Enable opt-in sync first".to_owned();
            }
        }
        _ => {}
    }
}

pub(super) fn apply_library_local_action(
    state: &mut ShellState,
    target: InternalHitTarget,
) -> Option<bool> {
    match target {
        InternalHitTarget::ToggleExtensionEnabled(idx) => {
            state.extensions.get_mut(idx)?.enabled = !state.extensions[idx].enabled;
            Some(true)
        }
        InternalHitTarget::OpenDialog(id) => {
            if let Some(spec) = crate::dialogs::dialog_spec_for_state(&id, state) {
                state.modal_dialog.open_from_spec(spec);
            }
            Some(false)
        }
        InternalHitTarget::RemoveBookmark(idx) => (idx < state.bookmarks.len()).then(|| {
            state.bookmarks.remove(idx);
            false
        }),
        InternalHitTarget::RemoveExtension(idx) => (idx < state.extensions.len()).then(|| {
            state.extensions.remove(idx);
            false
        }),
        InternalHitTarget::OpenDevTools => {
            state.devtools.open = true;
            Some(false)
        }
        InternalHitTarget::SwitchProfile(idx) => Some(state.switch_profile_index(idx) && false),
        InternalHitTarget::SwitchWorkspace(idx) => {
            let (profile_id, ws_id, tab_id) = {
                let profile = state.active_profile()?;
                let ws = profile.workspaces.get(idx)?;
                (profile.meta.id.clone(), ws.id.clone(), ws.active_tab_id)
            };
            let _ = state.switch_to(&profile_id, &ws_id, tab_id);
            Some(false)
        }
        InternalHitTarget::CloseTab(tab_id) => {
            let _ = state.close_tab(tab_id);
            Some(false)
        }
        InternalHitTarget::UpdateSetting { key, value } => {
            let _ = super::settings_specs::apply_settings_change(state, &key, &value);
            Some(true)
        }
        _ => None,
    }
}

pub(super) fn commit_custom_rule(state: &mut ShellState) -> bool {
    let trimmed = state.custom_rule_input.trim();
    if trimmed.is_empty() {
        return false;
    }
    state
        .settings
        .content_blocking
        .custom_rules
        .push(trimmed.to_owned());
    state.custom_rule_input.clear();
    true
}

pub(super) fn apply_onboarding_local(state: &mut ShellState, target: InternalHitTarget) -> bool {
    match target {
        InternalHitTarget::StartBrowsing | InternalHitTarget::OnboardingSkip => {
            state.settings.onboarding_completed = true;
            super::actions::navigate_active_tab(state, "browsr://home", "Home");
            true
        }
        InternalHitTarget::OnboardingNext => {
            state.onboarding.step_index = current_onboarding_index(state);
            let next = state.onboarding.advance();
            if next == "home" {
                state.settings.onboarding_completed = true;
                super::actions::navigate_active_tab(state, "browsr://home", "Home");
                true
            } else {
                super::actions::navigate_active_tab(state, &format!("browsr://{next}"), "Welcome");
                false
            }
        }
        _ => false,
    }
}

pub(super) fn current_onboarding_index(state: &ShellState) -> usize {
    state
        .active_tab()
        .and_then(|t| super::actions::normalize_internal_route(&t.url))
        .and_then(super::onboarding::onboarding_step)
        .map_or(state.onboarding.step_index, |spec| spec.index)
}
