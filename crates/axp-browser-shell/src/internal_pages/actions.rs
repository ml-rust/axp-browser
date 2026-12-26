//! Hit-testing, state mutation, keyboard editing, and persistence for `browsr://` pages.

use std::path::PathBuf;
use std::sync::mpsc::SyncSender;
use std::time::Instant;

use axp_browser_proto::{
    BOOKMARKS_URL, BrokenSiteCategory, BrowserSettings, CRASHES_URL, DOWNLOADS_URL, EXTENSIONS_URL,
    FilterListKind, HISTORY_URL, LayoutPreference, PASSWORDS_URL, REPORT_SITE_URL, SETTINGS_URL,
    SearchEngine, SettingsCategory, ThemePreference, WELCOME_URL,
};

use crate::interaction::{InternalHitKind, InternalPageHit};
use crate::model::{ShellState, SidebarMode, ThemeMode};
use crate::shell::layout::PixelRect;
use crate::tokens::derive_tint_rgb;

use crate::agent_sessions::AGENT_ROUTES;
use crate::exceptions::{compute_exception_layout, exception_spec};

use super::agent_pages::build_agent_page_styled;
use super::home_page::build_home_page_styled;
use super::library_pages::{LIBRARY_ROUTES, build_library_page_styled};
use super::managers::build_manager_scene;
use super::onboarding::{ONBOARDING_ROUTES, build_onboarding_scene_styled};
use super::pending::{
    InternalActionOutcome, PendingCommand, SettingsWriteRequest, enqueue_settings_write,
};
use super::settings_pages::build_settings_route_styled;
use super::settings_specs::SETTINGS_ROUTES;
use super::sync_settings::{SYNC_SETTINGS_URL, SyncBackendOption};
use super::widgets::{PageScene, theme_palette};

impl ShellState {
    /// Create a new [`ShellState`] initialized from persisted [`BrowserSettings`].
    ///
    /// Opens `browsr://welcome` when `initial_url` is `None` and onboarding is incomplete.
    #[must_use]
    pub fn with_settings(
        profile_id: &str,
        initial_url: Option<&str>,
        settings: BrowserSettings,
        data_dir: Option<PathBuf>,
    ) -> Self {
        Self::with_settings_inner(profile_id, initial_url, settings, data_dir, true)
    }

    /// Replace `self.settings` and apply theme, layout, and accent color to live chrome state.
    pub fn apply_settings(&mut self, settings: BrowserSettings) {
        self.settings = settings;
        self.sync_from_settings();
    }

    /// Synchronize live chrome theme, sidebar mode, and active profile accent from `self.settings`.
    pub fn sync_from_settings(&mut self) {
        self.theme_mode = theme_mode_from_pref(self.settings.theme);
        self.sidebar_mode = sidebar_mode_from_pref(self.settings.layout);
        let accent = self.settings.accent_rgb;
        if let Some(profile) = self.active_profile_mut() {
            profile.meta.accent_rgb = accent;
            profile.meta.tint_rgb = derive_tint_rgb(accent);
        }
    }
}

fn theme_mode_from_pref(pref: ThemePreference) -> ThemeMode {
    match pref {
        ThemePreference::System => ThemeMode::System,
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::Dark => ThemeMode::Dark,
    }
}

fn sidebar_mode_from_pref(pref: LayoutPreference) -> SidebarMode {
    match pref {
        LayoutPreference::TabsOnTop => SidebarMode::TopTabStrip,
        LayoutPreference::TabsOnSide => SidebarMode::VerticalExpanded,
        LayoutPreference::UnifiedSidebar => SidebarMode::VerticalCompact,
    }
}

pub(super) const ZOOM_MIN: u16 = 80;
pub(super) const ZOOM_MAX: u16 = 150;
pub(super) const ZOOM_STEP: u16 = 10;

/// Interactive element hit-tested inside `browsr://welcome` or `browsr://settings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InternalHitTarget {
    /// Select a default search engine.
    SelectSearchEngine(SearchEngine),
    /// Toggle live search suggestions.
    ToggleSearchSuggestions,
    /// Select a browser layout preference.
    SelectLayout(LayoutPreference),
    /// Select an accent color swatch RGB value.
    SelectAccent([u8; 3]),
    /// Toggle the content-blocking shield between `Standard` and `Off`.
    ToggleShield,
    /// Toggle automatic update checks.
    ToggleCheckForUpdates,
    /// Complete onboarding and navigate to `browsr://home`.
    StartBrowsing,
    /// Skip remaining onboarding steps and navigate to `browsr://home`.
    OnboardingSkip,
    /// Advance to the next onboarding step, or complete onboarding on the final step.
    OnboardingNext,
    /// Switch the active category on `browsr://settings`.
    SelectSettingsCategory(SettingsCategory),
    /// Select a theme preference.
    SelectTheme(ThemePreference),
    /// Decrease default page zoom by 10%.
    ZoomOut,
    /// Increase default page zoom by 10%.
    ZoomIn,
    /// Toggle a built-in content-blocking filter list.
    ToggleFilterList(FilterListKind),
    /// Focus the custom Adblock rule text input.
    FocusCustomRuleInput,
    /// Focus the Settings or Library filter/search bar input.
    FocusFilterInput,
    /// Append the current draft rule to custom Adblock rules.
    AddCustomRule,
    /// Remove a custom Adblock rule by index.
    RemoveCustomRule(usize),
    /// Toggle whether an installed extension is enabled.
    ToggleExtensionEnabled(usize),
    /// Toggle opt-in E2E encrypted sync on `browsr://settings#sync`.
    ToggleSyncEnabled,
    /// Select the sync backend on `browsr://settings#sync`.
    SelectSyncBackend(SyncBackendOption),
    /// Trigger a manual sync cycle on `browsr://settings#sync`.
    SyncNow,
    /// Open the native directory picker to change the default downloads folder.
    ChangeDownloadDir,
    /// Toggle asking where to save each downloaded file.
    ToggleAskDownloadLocation,
    /// Revoke a single stored site permission row by index.
    RevokeSitePermission(usize),
    /// Clear all stored site permissions.
    ClearSitePermissions,
    /// Delete a single crash report row by index.
    DeleteCrashReport(usize),
    /// Clear all recorded crash reports.
    ClearCrashReports,
    /// Select a broken-site issue category on `browsr://report`.
    SelectReportCategory(BrokenSiteCategory),
    /// Pause an active download by identifier.
    PauseDownload(u64),
    /// Resume a paused download by identifier.
    ResumeDownload(u64),
    /// Cancel an active or paused download by identifier.
    CancelDownload(u64),
    /// Retry a failed or canceled download by identifier.
    RetryDownload(u64),
    /// Clear finished (completed, failed, or canceled) download entries.
    ClearFinishedDownloads,
    /// Reveal a completed download in the system file manager.
    OpenDownloadFolder(u64),
    /// Focus the omnibox input from the new-tab search pill.
    FocusOmnibox,
    /// Focus the centered `browsr://home` search input directly (independent of the omnibox).
    FocusHomeSearch,
    /// Navigate the active tab to a URL and title.
    NavigateUrl {
        /// Destination URL string.
        url: String,
        /// Display title for the navigated tab.
        title: String,
    },
    /// Navigate back in active tab history from an exception page.
    GoBack,
    /// Pause the active agent session.
    AgentPause,
    /// Resume a paused agent session after explicit user review.
    AgentResume,
    /// Transfer exclusive control to the human operator.
    AgentTakeover,
    /// Revoke all grants and disconnect the active agent session.
    AgentDisconnect,
    /// Open a modal dialog by its identifier.
    OpenDialog(String),
    /// Update a setting key/value pair via authoritative host `SettingsUpdate`.
    UpdateSetting {
        /// Canonical setting key name.
        key: String,
        /// Canonical string-encoded setting value.
        value: String,
    },
    /// Remove a saved bookmark by 0-based index.
    RemoveBookmark(usize),
    /// Remove an installed extension by 0-based index.
    RemoveExtension(usize),
    /// Open the browser developer tools dock.
    OpenDevTools,
    /// Switch to the profile at the given 0-based index.
    SwitchProfile(usize),
    /// Switch to the workspace at the given 0-based index in the active profile.
    SwitchWorkspace(usize),
    /// Close a browser tab by its stable tab identifier.
    CloseTab(u64),
}

pub use super::actions_control::control_command_for_internal_target;
use super::actions_control::{
    apply_agent_action, apply_diagnostics_action, apply_library_local_action,
    apply_list_cleanup_action, apply_onboarding_local, apply_settings_action, apply_sync_action,
    commit_custom_rule, current_onboarding_index,
};

/// Normalize a `browsr://` or `axp://` URL into a canonical route identifier.
///
/// Preserves `#sync` on `settings#sync` as `"sync"`, and strips trailing `/`, `?`, and `#`.
pub(super) fn normalize_internal_route(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("browsr://")
        .or_else(|| url.strip_prefix("axp://"))?;
    let trimmed = rest.trim_end_matches('/');
    if trimmed == "settings#sync" {
        return Some("sync");
    }
    let route = trimmed
        .split(['?', '#'])
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    let canonical = match route {
        "onboarding" => "welcome",
        "autofill" => "addresses",
        "tab-groups" => "groups",
        "task-manager" => "tasks",
        "reading-list" => "reading",
        "external-links" => "routes",
        other => other,
    };
    (!canonical.is_empty()).then_some(canonical)
}

/// Map a legacy [`SettingsCategory`] to its unified settings route identifier.
pub(super) const fn settings_route_for_category(cat: SettingsCategory) -> &'static str {
    match cat {
        SettingsCategory::Appearance => "appearance",
        SettingsCategory::Search => "engines",
        SettingsCategory::ContentBlocking => "privacy",
        SettingsCategory::PrivacySecurity => "privacy",
        SettingsCategory::Profiles => "profile-settings",
        SettingsCategory::AgentAxp => "axp",
        SettingsCategory::Sync => "sync",
        SettingsCategory::Downloads => "download-settings",
    }
}

/// Return `true` when `url` is a built-in `browsr://` or `axp://` screen rendered by the shell.
#[must_use]
pub fn is_internal_url(url: &str) -> bool {
    if matches!(
        url,
        WELCOME_URL
            | SETTINGS_URL
            | SYNC_SETTINGS_URL
            | BOOKMARKS_URL
            | HISTORY_URL
            | DOWNLOADS_URL
            | PASSWORDS_URL
            | EXTENSIONS_URL
            | CRASHES_URL
            | REPORT_SITE_URL
    ) {
        return true;
    }
    let Some(route_id) = normalize_internal_route(url) else {
        return false;
    };
    route_id == "home"
        || route_id == "settings"
        || route_id == "crashes"
        || route_id == "report"
        || LIBRARY_ROUTES.iter().any(|(id, _)| *id == route_id)
        || SETTINGS_ROUTES.iter().any(|(id, _)| *id == route_id)
        || AGENT_ROUTES.contains(&route_id)
        || exception_spec(route_id).is_some()
        || ONBOARDING_ROUTES.contains(&route_id)
}

/// Build cached [`InternalPageHit`] entries for the active internal page using active theme tokens.
#[must_use]
pub fn build_internal_page_hits(
    state: &ShellState,
    content_rect: PixelRect,
) -> Vec<InternalPageHit> {
    if !content_rect.is_non_empty() {
        return Vec::new();
    }
    let Some(url) = state.active_tab().map(|t| t.url.as_str()) else {
        return Vec::new();
    };
    let Some(route_id) = normalize_internal_route(url) else {
        return Vec::new();
    };
    if let Some(spec) = exception_spec(route_id) {
        let layout = compute_exception_layout(content_rect, spec.cta_label, "Go back", 1.0);
        return vec![
            InternalPageHit {
                id: format!("exception:primary:{route_id}"),
                rect: layout.primary_btn,
                kind: InternalHitKind::Button,
                target: InternalHitTarget::NavigateUrl {
                    url: url.to_owned(),
                    title: spec.title.to_owned(),
                },
            },
            InternalPageHit {
                id: format!("exception:back:{route_id}"),
                rect: layout.secondary_btn,
                kind: InternalHitKind::Button,
                target: InternalHitTarget::GoBack,
            },
        ];
    }
    let palette = theme_palette(state.theme_mode);
    let rgb = state.settings.accent_rgb;
    let accent = [rgb[0], rgb[1], rgb[2], 255];
    let scroll = state.internal_page_scroll_y;
    let filter = state.internal_page_filter.as_str();
    let scene = if route_id == "home" {
        build_home_page_styled(state, content_rect, &palette, None, accent, false).0
    } else if ONBOARDING_ROUTES.contains(&route_id) {
        build_onboarding_scene_styled(route_id, &state.onboarding, content_rect, &palette, accent).0
    } else if route_id == "settings" {
        let res = settings_route_for_category(state.active_settings_category);
        build_settings_route_styled(
            res,
            state,
            filter,
            scroll,
            content_rect,
            &palette,
            None,
            accent,
        )
        .0
    } else if SETTINGS_ROUTES.iter().any(|(id, _)| *id == route_id) {
        build_settings_route_styled(
            route_id,
            state,
            filter,
            scroll,
            content_rect,
            &palette,
            None,
            accent,
        )
        .0
    } else if LIBRARY_ROUTES.iter().any(|(id, _)| *id == route_id) {
        build_library_page_styled(
            route_id,
            state,
            filter,
            scroll,
            content_rect,
            &palette,
            None,
            accent,
        )
        .0
    } else if AGENT_ROUTES.contains(&route_id) {
        build_agent_page_styled(route_id, state, content_rect, &palette, None, accent).0
    } else {
        let mut sc = PageScene::new();
        build_manager_scene(url, None, &mut sc, state, content_rect, &palette, accent);
        sc
    };
    scene.to_internal_page_hits()
}

/// Hit-test a window coordinate `(x, y)` inside an active `browsr://` or `axp://` screen.
#[must_use]
pub fn hit_test_internal_page(
    state: &ShellState,
    content_rect: PixelRect,
    x: f32,
    y: f32,
) -> Option<InternalHitTarget> {
    if !content_rect.contains(x, y) {
        return None;
    }
    build_internal_page_hits(state, content_rect)
        .into_iter()
        .rev()
        .find(|hb| hb.rect.contains(x, y))
        .map(|hb| hb.target)
}

/// Authoritatively dispatch an [`InternalHitTarget`] with zero pre-ack shadow mutations
/// for host-owned state.
///
/// Host-owned targets emit a [`axp_browser_proto::ShellControlCommand`] and [`PendingCommand`]
/// without mutating local `ShellState` before host acknowledgment (`ANAS-04.01`, `ANAS-05.04`).
pub fn dispatch_internal_action(
    state: &mut ShellState,
    target: InternalHitTarget,
    base_revision: u64,
    command_id: u64,
    settings_tx: Option<&SyncSender<SettingsWriteRequest>>,
) -> InternalActionOutcome {
    let blurred = blur_rule_editor_if_needed(state, &target);
    if let Some(outcome) = dispatch_host_internal_action(state, &target, base_revision, command_id)
    {
        return outcome;
    }
    let mut persist = false;
    match target {
        InternalHitTarget::StartBrowsing
        | InternalHitTarget::OnboardingSkip
        | InternalHitTarget::OnboardingNext => {
            persist = apply_onboarding_local(state, target);
        }
        InternalHitTarget::SelectSettingsCategory(cat) => {
            if state.active_settings_category != cat {
                state.reset_internal_page_view_state();
            }
            state.active_settings_category = cat;
            if cat != SettingsCategory::Sync
                && state
                    .active_tab()
                    .is_some_and(|t| t.url == SYNC_SETTINGS_URL)
            {
                navigate_active_tab(state, SETTINGS_URL, "Settings");
            }
        }
        InternalHitTarget::FocusCustomRuleInput => state.custom_rule_editor_focused = true,
        InternalHitTarget::FocusFilterInput => {
            state.omnibox.focused = false;
            state.home_search.focused = false;
            state.internal_page_filter_focused = true;
        }
        InternalHitTarget::AddCustomRule => {
            if !commit_custom_rule(state) {
                return InternalActionOutcome {
                    redraw: blurred,
                    command: None,
                    extra_commands: Vec::new(),
                    pending: None,
                };
            }
            persist = true;
        }
        InternalHitTarget::RemoveCustomRule(idx) => {
            if idx < state.settings.content_blocking.custom_rules.len() {
                state.settings.content_blocking.custom_rules.remove(idx);
                persist = true;
            } else {
                return InternalActionOutcome {
                    redraw: blurred,
                    command: None,
                    extra_commands: Vec::new(),
                    pending: None,
                };
            }
        }
        InternalHitTarget::FocusOmnibox => {
            state.home_search.focused = false;
            state.omnibox.focused = true;
        }
        InternalHitTarget::FocusHomeSearch => {
            state.omnibox.focused = false;
            state.home_search.focused = true;
        }
        InternalHitTarget::NavigateUrl { url, title } => navigate_active_tab(state, &url, &title),
        InternalHitTarget::SelectReportCategory(cat) => state.report_site_category = cat,
        InternalHitTarget::OpenDialog(id) => {
            if let Some(spec) = crate::dialogs::dialog_spec_for_state(&id, state) {
                state.modal_dialog.open_from_spec(spec);
            }
        }
        InternalHitTarget::RemoveBookmark(idx) => {
            if idx < state.bookmarks.len() {
                state.bookmarks.remove(idx);
            }
        }
        InternalHitTarget::RemoveExtension(idx) => {
            if idx < state.extensions.len() {
                state.extensions.remove(idx);
            }
        }
        InternalHitTarget::OpenDevTools => {
            state.devtools.open = true;
        }
        InternalHitTarget::GoBack | InternalHitTarget::ChangeDownloadDir => {}
        _ => {}
    }
    state.sync_from_settings();
    if persist && let Some(dir) = state.data_dir.as_deref() {
        let _ = enqueue_settings_write(dir, &state.settings, settings_tx);
    }
    InternalActionOutcome {
        redraw: true,
        command: None,
        extra_commands: Vec::new(),
        pending: None,
    }
}

fn dispatch_host_internal_action(
    state: &mut ShellState,
    target: &InternalHitTarget,
    base_revision: u64,
    command_id: u64,
) -> Option<InternalActionOutcome> {
    let completing_onboarding = matches!(
        target,
        InternalHitTarget::OnboardingSkip | InternalHitTarget::StartBrowsing
    ) || (matches!(target, InternalHitTarget::OnboardingNext)
        && current_onboarding_index(state) >= ONBOARDING_ROUTES.len().saturating_sub(1));
    let cmd = control_command_for_internal_target(state, target)?;
    if matches!(target, InternalHitTarget::OnboardingNext) && !completing_onboarding {
        state.onboarding.step_index = current_onboarding_index(state);
        let _ = state.onboarding.advance();
    }
    let mut extra_commands = Vec::new();
    if completing_onboarding
        && let Some(tab_id) = state.active_workspace().and_then(|w| w.active_tab_id)
    {
        extra_commands.push(axp_browser_proto::ShellControlCommand::Navigate {
            tab_id,
            url: "browsr://home".to_owned(),
        });
    }
    let expected_uri = match target {
        InternalHitTarget::NavigateUrl { url, .. } => Some(url.clone()),
        _ if completing_onboarding => Some("browsr://home".to_owned()),
        _ => None,
    };
    Some(InternalActionOutcome {
        redraw: true,
        command: Some(cmd),
        extra_commands,
        pending: Some(PendingCommand {
            command_id,
            target: target.clone(),
            expected_uri,
            base_revision,
            sent_at: Instant::now(),
        }),
    })
}

fn blur_rule_editor_if_needed(state: &mut ShellState, target: &InternalHitTarget) -> bool {
    let mut blurred = false;
    if !matches!(target, InternalHitTarget::FocusCustomRuleInput)
        && state.custom_rule_editor_focused
    {
        state.custom_rule_editor_focused = false;
        blurred = true;
    }
    if !matches!(target, InternalHitTarget::FocusHomeSearch) && state.home_search.focused {
        state.home_search.focused = false;
        state.home_search.input.clear_preedit();
        blurred = true;
    }
    if !matches!(target, InternalHitTarget::FocusFilterInput) && state.internal_page_filter_focused
    {
        state.internal_page_filter_focused = false;
        blurred = true;
    }
    blurred
}

/// Apply an [`InternalHitTarget`] action, sync live chrome, and persist settings when `data_dir` is set.
pub fn apply_internal_action(state: &mut ShellState, target: InternalHitTarget) -> bool {
    let blurred = blur_rule_editor_if_needed(state, &target);
    let Some(persist) = apply_internal_action_inner(state, target) else {
        return blurred;
    };
    state.sync_from_settings();
    if persist && let Some(dir) = state.data_dir.as_deref() {
        persist_settings_logged(dir, &state.settings);
    }
    true
}

fn apply_internal_action_inner(state: &mut ShellState, target: InternalHitTarget) -> Option<bool> {
    let mut persist = true;
    match target {
        InternalHitTarget::StartBrowsing
        | InternalHitTarget::OnboardingSkip
        | InternalHitTarget::OnboardingNext => persist = apply_onboarding_local(state, target),
        InternalHitTarget::SelectSettingsCategory(cat) => {
            state.active_settings_category = cat;
            if cat != SettingsCategory::Sync
                && state
                    .active_tab()
                    .is_some_and(|t| t.url == SYNC_SETTINGS_URL)
            {
                navigate_active_tab(state, SETTINGS_URL, "Settings");
            }
            persist = false;
        }
        InternalHitTarget::FocusCustomRuleInput => {
            state.custom_rule_editor_focused = true;
            persist = false;
        }
        InternalHitTarget::FocusFilterInput => {
            state.omnibox.focused = false;
            state.home_search.focused = false;
            state.internal_page_filter_focused = true;
            persist = false;
        }
        InternalHitTarget::AddCustomRule => {
            if !commit_custom_rule(state) {
                return None;
            }
        }
        InternalHitTarget::RemoveCustomRule(idx) => {
            if idx < state.settings.content_blocking.custom_rules.len() {
                state.settings.content_blocking.custom_rules.remove(idx);
            } else {
                return None;
            }
        }
        InternalHitTarget::FocusOmnibox => {
            state.home_search.focused = false;
            state.omnibox.focused = true;
            persist = false;
        }
        InternalHitTarget::FocusHomeSearch => {
            state.omnibox.focused = false;
            state.home_search.focused = true;
            persist = false;
        }
        InternalHitTarget::NavigateUrl { url, title } => {
            navigate_active_tab(state, &url, &title);
            persist = false;
        }
        InternalHitTarget::GoBack => persist = false,
        InternalHitTarget::AgentPause
        | InternalHitTarget::AgentResume
        | InternalHitTarget::AgentTakeover
        | InternalHitTarget::AgentDisconnect => {
            apply_agent_action(state, target);
            persist = false;
        }
        InternalHitTarget::ToggleExtensionEnabled(_)
        | InternalHitTarget::OpenDialog(_)
        | InternalHitTarget::RemoveBookmark(_)
        | InternalHitTarget::RemoveExtension(_)
        | InternalHitTarget::OpenDevTools
        | InternalHitTarget::SwitchProfile(_)
        | InternalHitTarget::SwitchWorkspace(_)
        | InternalHitTarget::CloseTab(_)
        | InternalHitTarget::UpdateSetting { .. } => {
            return apply_library_local_action(state, target);
        }
        InternalHitTarget::ToggleSyncEnabled
        | InternalHitTarget::SelectSyncBackend(_)
        | InternalHitTarget::SyncNow => apply_sync_action(state, target),
        InternalHitTarget::ChangeDownloadDir
        | InternalHitTarget::PauseDownload(_)
        | InternalHitTarget::ResumeDownload(_)
        | InternalHitTarget::CancelDownload(_)
        | InternalHitTarget::RetryDownload(_)
        | InternalHitTarget::OpenDownloadFolder(_) => persist = false,
        InternalHitTarget::ClearFinishedDownloads
        | InternalHitTarget::RevokeSitePermission(_)
        | InternalHitTarget::ClearSitePermissions => {
            if !apply_list_cleanup_action(state, target) {
                return None;
            }
            persist = false;
        }
        InternalHitTarget::DeleteCrashReport(_)
        | InternalHitTarget::ClearCrashReports
        | InternalHitTarget::SelectReportCategory(_) => {
            if !apply_diagnostics_action(state, target) {
                return None;
            }
            persist = false;
        }
        other => apply_settings_action(state, other),
    }
    Some(persist)
}

fn persist_settings_logged(dir: &std::path::Path, settings: &BrowserSettings) {
    let _ = enqueue_settings_write(dir, settings, None);
}

/// Handle keyboard input when an internal-page text input (filter bar or custom rule editor) is focused.
pub fn handle_internal_key(
    state: &mut ShellState,
    text: Option<&str>,
    is_backspace: bool,
    is_enter: bool,
    is_escape: bool,
) -> bool {
    if state.internal_page_filter_focused {
        if is_escape {
            state.internal_page_filter_focused = false;
            return true;
        }
        if is_backspace {
            state.internal_page_filter.pop();
            state.internal_page_scroll_y = 0;
            return true;
        }
        if let Some(input) = text {
            let clean: String = input.chars().filter(|ch| !ch.is_control()).collect();
            if !clean.is_empty() {
                state.internal_page_filter.push_str(&clean);
                state.internal_page_scroll_y = 0;
                return true;
            }
        }
        return false;
    }
    if !state.custom_rule_editor_focused {
        return false;
    }
    if is_escape {
        state.custom_rule_editor_focused = false;
        return true;
    }
    if is_enter {
        if commit_custom_rule(state)
            && let Some(dir) = state.data_dir.as_deref()
        {
            persist_settings_logged(dir, &state.settings);
        }
        return true;
    }
    if is_backspace {
        state.custom_rule_input.pop();
        return true;
    }
    if let Some(input) = text {
        let clean: String = input.chars().filter(|ch| !ch.is_control()).collect();
        if !clean.is_empty() {
            state.custom_rule_input.push_str(&clean);
            return true;
        }
    }
    false
}

pub(super) fn navigate_active_tab(state: &mut ShellState, url: &str, title: &str) {
    state.reset_internal_page_view_state();
    if let Some(ws) = state.active_workspace_mut()
        && let Some(active_id) = ws.active_tab_id
        && let Some(tab) = ws.tabs.iter_mut().find(|t| t.tab_id == active_id)
    {
        tab.url = url.to_owned();
        tab.title = title.to_owned();
        tab.tls_secure = url.starts_with("https://");
    }
    state.omnibox.text = url.to_owned();
}

/// Open `browsr://settings` in a new tab or focus it if already open in the active workspace.
pub(crate) fn open_or_focus_settings(state: &mut ShellState) {
    let existing = state
        .active_workspace()
        .and_then(|ws| ws.tabs.iter().find(|t| t.url == SETTINGS_URL))
        .map(|t| t.tab_id);
    if let Some(tab_id) = existing {
        let profile_id = state.active_profile_id.clone();
        if let Some(ws_id) = state.active_workspace().map(|ws| ws.id.clone())
            && let Err(err) = state.switch_to(&profile_id, &ws_id, Some(tab_id))
        {
            eprintln!("axp-browser-shell: failed to switch to settings tab {tab_id}: {err}");
        }
        state
            .pending_control_commands
            .push(axp_browser_proto::ShellControlCommand::ActivateTab { tab_id });
    } else {
        state.open_tab("Settings", SETTINGS_URL);
    }
}

/// Toggle light/dark theme mode, sync chrome state, and persist when `data_dir` is set.
pub(crate) fn toggle_theme_mode(state: &mut ShellState) {
    state.settings.theme = match state.settings.theme {
        ThemePreference::Light => ThemePreference::Dark,
        ThemePreference::Dark | ThemePreference::System => ThemePreference::Light,
    };
    state.sync_from_settings();
    if let Some(dir) = state.data_dir.as_deref() {
        persist_settings_logged(dir, &state.settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internal_pages::render::build_settings_scene;
    use crate::model::ThemeMode;
    use axp_browser_proto::{BrowserSettings, ShellControlCommand};

    fn content_area() -> PixelRect {
        PixelRect {
            x: 0,
            y: 0,
            width: 1024,
            height: 700,
        }
    }

    fn center(r: PixelRect) -> (f32, f32) {
        (
            r.x as f32 + r.width as f32 * 0.5,
            r.y as f32 + r.height as f32 * 0.5,
        )
    }

    fn find_hit(state: &ShellState, target: &InternalHitTarget) -> PixelRect {
        let palette = theme_palette(state.theme_mode);
        let accent = [8, 105, 95, 255];
        let url = state.active_tab().map(|t| t.url.as_str()).unwrap_or("");
        let route_id = normalize_internal_route(url).unwrap_or("general");
        let scene = if ONBOARDING_ROUTES.contains(&route_id) {
            build_onboarding_scene_styled(
                route_id,
                &state.onboarding,
                content_area(),
                &palette,
                accent,
            )
            .0
        } else {
            let mut sc = PageScene::new();
            build_settings_scene(None, &mut sc, state, content_area(), &palette, accent);
            sc
        };
        scene
            .hits
            .into_iter()
            .find(|hb| &hb.target == target)
            .map(|hb| hb.rect)
            .expect("target rect")
    }

    #[test]
    fn welcome_hit_testing_and_onboarding_skip_next_emit_host_commands() {
        let settings = BrowserSettings::default();
        let mut state = ShellState::with_settings("default", None, settings, None);
        state.apply_host_tab_sync(
            &[(10, "Welcome".to_owned(), WELCOME_URL.to_owned())],
            Some(10),
        );
        assert_eq!(
            state.active_tab().map(|t| t.url.as_str()),
            Some(WELCOME_URL)
        );

        let next_rect = find_hit(&state, &InternalHitTarget::OnboardingNext);
        let (nx, ny) = center(next_rect);
        assert_eq!(
            hit_test_internal_page(&state, content_area(), nx, ny),
            Some(InternalHitTarget::OnboardingNext)
        );
        let next_out =
            dispatch_internal_action(&mut state, InternalHitTarget::OnboardingNext, 1, 7, None);
        assert!(next_out.redraw);
        assert_eq!(state.onboarding.step_index, 1);
        assert_eq!(
            next_out.command,
            Some(ShellControlCommand::Navigate {
                tab_id: 10,
                url: "browsr://on-import".to_owned(),
            })
        );
        assert!(next_out.extra_commands.is_empty());

        let skip_rect = find_hit(&state, &InternalHitTarget::OnboardingSkip);
        let (sx, sy) = center(skip_rect);
        assert_eq!(
            hit_test_internal_page(&state, content_area(), sx, sy),
            Some(InternalHitTarget::OnboardingSkip)
        );
        let skip_out =
            dispatch_internal_action(&mut state, InternalHitTarget::OnboardingSkip, 2, 8, None);
        assert!(skip_out.redraw);
        assert_eq!(
            skip_out.command,
            Some(ShellControlCommand::SettingsUpdate {
                key: "onboarding_completed".to_owned(),
                value: "true".to_owned(),
            })
        );
        assert_eq!(
            skip_out.extra_commands,
            vec![ShellControlCommand::Navigate {
                tab_id: 10,
                url: "browsr://home".to_owned(),
            }]
        );

        state.apply_host_tab_sync(
            &[(10, "Complete".to_owned(), "browsr://on-complete".to_owned())],
            Some(10),
        );
        let final_out =
            dispatch_internal_action(&mut state, InternalHitTarget::OnboardingNext, 3, 9, None);
        assert_eq!(
            final_out.command,
            Some(ShellControlCommand::SettingsUpdate {
                key: "onboarding_completed".to_owned(),
                value: "true".to_owned(),
            })
        );
        assert_eq!(
            final_out.extra_commands,
            vec![ShellControlCommand::Navigate {
                tab_id: 10,
                url: "browsr://home".to_owned(),
            }]
        );
    }

    #[test]
    fn navigate_url_go_back_and_focus_settings_emit_host_commands() {
        let mut state = ShellState::new("default", Some(SETTINGS_URL));
        state.apply_host_tab_sync(
            &[
                (10, "Settings".to_owned(), SETTINGS_URL.to_owned()),
                (11, "Home".to_owned(), "browsr://home".to_owned()),
            ],
            Some(11),
        );
        assert_eq!(
            control_command_for_internal_target(
                &state,
                &InternalHitTarget::NavigateUrl {
                    url: "browsr://privacy".to_owned(),
                    title: "Privacy".to_owned(),
                }
            ),
            Some(ShellControlCommand::Navigate {
                tab_id: 11,
                url: "browsr://privacy".to_owned(),
            })
        );
        assert_eq!(
            control_command_for_internal_target(&state, &InternalHitTarget::GoBack),
            Some(ShellControlCommand::Back { tab_id: 11 })
        );
        let _ = state.drain_control_commands();
        open_or_focus_settings(&mut state);
        assert_eq!(
            state.drain_control_commands(),
            vec![ShellControlCommand::ActivateTab { tab_id: 10 }]
        );
    }

    #[test]
    fn dispatch_internal_action_emits_pending_command_without_shadow_mutation() {
        let mut state = ShellState::new("default", Some(SETTINGS_URL));
        state.extensions.push(axp_browser_proto::ExtensionEntry {
            id: "ext-1".to_owned(),
            name: "Ext".to_owned(),
            version: "1.0".to_owned(),
            enabled: true,
            permissions: Vec::new(),
        });
        let outcome = dispatch_internal_action(
            &mut state,
            InternalHitTarget::ToggleExtensionEnabled(0),
            12,
            99,
            None,
        );
        assert!(outcome.redraw);
        assert_eq!(
            outcome.command,
            Some(ShellControlCommand::ExtensionSetEnabled {
                id: "ext-1".to_owned(),
                enabled: false,
            })
        );
        let pending = outcome.pending.expect("pending command");
        assert_eq!(pending.command_id, 99);
        assert_eq!(pending.base_revision, 12);
        // Zero pre-ack shadow mutation: host snapshot reconciles state.
        assert!(state.extensions[0].enabled);
    }

    #[test]
    fn settings_theme_zoom_and_custom_rule_editing() {
        let mut state = ShellState::new("default", Some(SETTINGS_URL));
        state.apply_host_tab_sync(
            &[(10, "Settings".to_owned(), SETTINGS_URL.to_owned())],
            Some(10),
        );
        let dark_rect = find_hit(
            &state,
            &InternalHitTarget::SelectTheme(ThemePreference::Dark),
        );
        let (dx, dy) = center(dark_rect);
        let dark_hit = hit_test_internal_page(&state, content_area(), dx, dy).expect("dark hit");
        assert!(apply_internal_action(&mut state, dark_hit));
        assert_eq!(state.theme_mode, ThemeMode::Dark);

        assert!(apply_internal_action(&mut state, InternalHitTarget::ZoomIn));
        assert_eq!(state.settings.clamped_zoom(), 110);
        assert!(apply_internal_action(
            &mut state,
            InternalHitTarget::ZoomOut
        ));
        assert_eq!(state.settings.clamped_zoom(), 100);

        state.custom_rule_editor_focused = true;
        assert!(handle_internal_key(
            &mut state,
            Some("||ads.test^"),
            false,
            false,
            false
        ));
        assert!(handle_internal_key(&mut state, None, false, true, false));
        assert_eq!(
            state.settings.content_blocking.custom_rules,
            vec!["||ads.test^".to_owned()]
        );
        assert!(apply_internal_action(
            &mut state,
            InternalHitTarget::RemoveCustomRule(0)
        ));
        assert!(state.settings.content_blocking.custom_rules.is_empty());
    }

    #[test]
    fn normalize_routes_and_sync_does_not_fabricate_synced_count() {
        assert_eq!(normalize_internal_route("browsr://home/"), Some("home"));
        assert_eq!(
            normalize_internal_route("axp://connections?tab=1#top"),
            Some("connections")
        );
        assert_eq!(
            normalize_internal_route("browsr://settings#sync"),
            Some("sync")
        );
        assert!(is_internal_url("axp://audit/"));
        assert!(is_internal_url("browsr://sync"));

        let mut state = ShellState::new("default", Some(SYNC_SETTINGS_URL));
        assert!(apply_internal_action(
            &mut state,
            InternalHitTarget::ToggleSyncEnabled
        ));
        assert!(apply_internal_action(
            &mut state,
            InternalHitTarget::SyncNow
        ));
        assert_eq!(state.sync_ui.sync_now_count, 0);
        assert_eq!(state.sync_ui.status_text, "Sync requested");
    }

    #[test]
    fn agent_routes_and_exception_ctas_hit_test() {
        let mut state = ShellState::new("default", Some("browsr://audit"));
        state.apply_host_tab_sync(
            &[(10, "Audit".to_owned(), "browsr://audit".to_owned())],
            Some(10),
        );
        let palette = theme_palette(state.theme_mode);
        let (scene, _) = build_agent_page_styled(
            "audit",
            &state,
            content_area(),
            &palette,
            None,
            [8, 105, 95, 255],
        );
        assert!(!scene.hits.is_empty());
        let first = &scene.hits[0];
        let (hx, hy) = center(first.rect);
        assert_eq!(
            hit_test_internal_page(&state, content_area(), hx, hy),
            Some(first.target.clone())
        );

        state.apply_host_tab_sync(
            &[(11, "Offline".to_owned(), "browsr://offline".to_owned())],
            Some(11),
        );
        let spec = exception_spec("offline").expect("offline spec");
        let layout = compute_exception_layout(content_area(), spec.cta_label, "Go back", 1.0);
        let (bx, by) = center(layout.secondary_btn);
        assert_eq!(
            hit_test_internal_page(&state, content_area(), bx, by),
            Some(InternalHitTarget::GoBack)
        );
    }

    #[test]
    fn control_command_maps_download_folder_and_crash_reports() {
        let mut state = ShellState::new("default", Some(CRASHES_URL));
        state.crash_reports.push(axp_browser_proto::CrashReport {
            report_id: "cr-42".to_owned(),
            timestamp_ms: 1_000,
            kind: axp_browser_proto::CrashKind::RendererExit {
                exit_code: None,
                signal: None,
            },
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            message: "oom".to_owned(),
            renderer_slot: None,
            sanitized_url: None,
        });
        assert_eq!(
            control_command_for_internal_target(&state, &InternalHitTarget::OpenDownloadFolder(9)),
            Some(ShellControlCommand::OpenDownloadFolder { id: 9 })
        );
        assert_eq!(
            control_command_for_internal_target(&state, &InternalHitTarget::DeleteCrashReport(0)),
            Some(ShellControlCommand::DeleteCrashReport {
                report_id: "cr-42".to_owned(),
            })
        );
        assert_eq!(
            control_command_for_internal_target(&state, &InternalHitTarget::DeleteCrashReport(5)),
            None
        );
        assert_eq!(
            control_command_for_internal_target(&state, &InternalHitTarget::ClearCrashReports),
            Some(ShellControlCommand::ClearCrashReports)
        );
    }

    #[test]
    fn control_command_maps_sync_extension_agent_and_settings_actions() {
        let mut state = ShellState::new("default", Some(SETTINGS_URL));
        state.extensions.push(axp_browser_proto::ExtensionEntry {
            id: "ext-alpha".to_owned(),
            name: "Alpha".to_owned(),
            version: "1.0.0".to_owned(),
            enabled: true,
            permissions: Vec::new(),
        });

        let sync_cfg = |enabled, backend: &str| {
            Some(ShellControlCommand::SyncConfigure {
                enabled,
                backend: backend.to_owned(),
                endpoint: None,
                token_ref: None,
                allow_loopback_http: false,
            })
        };
        assert_eq!(
            control_command_for_internal_target(&state, &InternalHitTarget::ToggleSyncEnabled),
            sync_cfg(true, "local_dir")
        );
        assert_eq!(
            control_command_for_internal_target(
                &state,
                &InternalHitTarget::SelectSyncBackend(SyncBackendOption::WebDav)
            ),
            sync_cfg(false, "webdav")
        );
        assert_eq!(
            control_command_for_internal_target(&state, &InternalHitTarget::SyncNow),
            Some(ShellControlCommand::SyncTrigger)
        );
        assert_eq!(
            control_command_for_internal_target(
                &state,
                &InternalHitTarget::ToggleExtensionEnabled(0)
            ),
            Some(ShellControlCommand::ExtensionSetEnabled {
                id: "ext-alpha".to_owned(),
                enabled: false,
            })
        );
        assert_eq!(
            control_command_for_internal_target(
                &state,
                &InternalHitTarget::ToggleExtensionEnabled(9)
            ),
            None
        );

        for (target, action) in [
            (InternalHitTarget::AgentPause, "pause"),
            (InternalHitTarget::AgentResume, "resume"),
            (InternalHitTarget::AgentTakeover, "takeover"),
            (InternalHitTarget::AgentDisconnect, "disconnect"),
        ] {
            assert_eq!(
                control_command_for_internal_target(&state, &target),
                Some(ShellControlCommand::AgentControl {
                    action: action.to_owned(),
                })
            );
        }

        assert_eq!(
            control_command_for_internal_target(
                &state,
                &InternalHitTarget::SelectTheme(ThemePreference::Dark)
            ),
            Some(ShellControlCommand::SettingsUpdate {
                key: "theme".to_owned(),
                value: "Dark".to_owned(),
            })
        );
        assert_eq!(
            control_command_for_internal_target(&state, &InternalHitTarget::ZoomIn),
            Some(ShellControlCommand::SettingsUpdate {
                key: "default_zoom_percent".to_owned(),
                value: "110".to_owned(),
            })
        );
        assert_eq!(
            control_command_for_internal_target(
                &state,
                &InternalHitTarget::SelectSearchEngine(SearchEngine::DuckDuckGo)
            ),
            Some(ShellControlCommand::SettingsUpdate {
                key: "search_engine".to_owned(),
                value: "DuckDuckGo".to_owned(),
            })
        );
        assert_eq!(
            control_command_for_internal_target(
                &state,
                &InternalHitTarget::SelectAccent([0x08, 0x69, 0x5f])
            ),
            Some(ShellControlCommand::SettingsUpdate {
                key: "accent_rgb".to_owned(),
                value: "#08695f".to_owned(),
            })
        );
    }

    #[test]
    fn route_aliases_normalize_and_pass_is_internal_url() {
        for (alias, canonical) in [
            ("browsr://onboarding", "welcome"),
            ("browsr://autofill", "addresses"),
            ("browsr://tab-groups", "groups"),
            ("browsr://task-manager", "tasks"),
            ("browsr://reading-list", "reading"),
            ("browsr://external-links", "routes"),
        ] {
            assert_eq!(normalize_internal_route(alias), Some(canonical));
            assert!(is_internal_url(alias), "{alias} must be internal");
        }
    }

    #[test]
    fn filter_bar_hit_target_focuses_and_filters_settings_and_library() {
        let mut state = ShellState::new("default", Some(SETTINGS_URL));
        state.apply_host_tab_sync(
            &[(10, "Settings".to_owned(), SETTINGS_URL.to_owned())],
            Some(10),
        );
        let hits = build_internal_page_hits(&state, content_area());
        let filter_hit = hits
            .iter()
            .find(|h| h.target == InternalHitTarget::FocusFilterInput)
            .expect("filter bar hit target");
        let (fx, fy) = center(filter_hit.rect);
        assert_eq!(
            hit_test_internal_page(&state, content_area(), fx, fy),
            Some(InternalHitTarget::FocusFilterInput)
        );
        let out =
            dispatch_internal_action(&mut state, InternalHitTarget::FocusFilterInput, 1, 1, None);
        assert!(out.redraw);
        assert!(state.internal_page_filter_focused);
        assert!(handle_internal_key(
            &mut state,
            Some("Theme"),
            false,
            false,
            false
        ));
        assert_eq!(state.internal_page_filter, "Theme");
        let filtered_hits = build_internal_page_hits(&state, content_area());
        assert!(
            filtered_hits
                .iter()
                .any(|h| matches!(h.target, InternalHitTarget::SelectTheme(_)))
        );
    }

    #[test]
    fn remove_bookmark_and_task_close_emit_authoritative_host_commands() {
        let mut state = ShellState::new("default", Some(BOOKMARKS_URL));
        state.bookmarks.push(crate::bookmarks::BookmarkEntry {
            title: "Example".to_owned(),
            url: "https://example.com".to_owned(),
            folder: None,
        });
        let outcome = dispatch_internal_action(
            &mut state,
            InternalHitTarget::RemoveBookmark(0),
            5,
            42,
            None,
        );
        assert_eq!(
            outcome.command,
            Some(ShellControlCommand::SettingsUpdate {
                key: "bookmark.remove".to_owned(),
                value: "https://example.com".to_owned(),
            })
        );
        assert_eq!(state.bookmarks.len(), 1, "no local-only shadow delete");

        assert_eq!(
            control_command_for_internal_target(&state, &InternalHitTarget::CloseTab(77)),
            Some(ShellControlCommand::CloseTab { tab_id: 77 })
        );

        state.apply_host_tab_sync(
            &[(20, "New Tab".to_owned(), "browsr://home".to_owned())],
            Some(20),
        );
        let home_hits = build_internal_page_hits(&state, content_area());
        assert!(
            home_hits
                .iter()
                .any(|h| h.target == InternalHitTarget::OpenDialog("wallpaper".to_owned()))
        );
    }
}
