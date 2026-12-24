//! Hit-testing, state mutation, keyboard editing, and persistence for `browsr://` pages.

use std::path::PathBuf;

use axp_browser_proto::{
    BOOKMARKS_URL, BrokenSiteCategory, BrowserSettings, CRASHES_URL, DOWNLOADS_URL, DownloadState,
    EXTENSIONS_URL, FilterListKind, HISTORY_URL, LayoutPreference, PASSWORDS_URL, REPORT_SITE_URL,
    SETTINGS_URL, SearchEngine, SettingsCategory, ShellControlCommand, ShieldMode, ThemePreference,
    WELCOME_URL, save_settings,
};

use crate::model::{ShellState, SidebarMode, ThemeMode};
use crate::shell::layout::PixelRect;
use crate::tokens::derive_tint_rgb;

use crate::exceptions::exception_spec;

use super::library_pages::LIBRARY_ROUTES;
use super::managers::build_manager_scene;
use super::onboarding::ONBOARDING_ROUTES;
use super::render::build_settings_scene;
use super::settings_specs::SETTINGS_ROUTES;
use super::sync_settings::{SYNC_SETTINGS_URL, SyncBackendOption};
use super::welcome::build_welcome_scene;
use super::widgets::{PageScene, dummy_palette};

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

const ZOOM_MIN: u16 = 80;
const ZOOM_MAX: u16 = 150;
const ZOOM_STEP: u16 = 10;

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
    /// Complete onboarding and navigate to `about:blank`.
    StartBrowsing,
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
}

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
            let entry = state.stored_permissions.get(*idx)?;
            Some(ShellControlCommand::RevokePermission {
                top_site: entry.top_site.clone(),
                origin: entry.origin.clone(),
                kind: entry.kind,
            })
        }
        InternalHitTarget::ClearSitePermissions => Some(ShellControlCommand::ClearPermissions),
        InternalHitTarget::OpenDownloadFolder(id) => {
            Some(ShellControlCommand::OpenDownloadFolder { id: *id })
        }
        InternalHitTarget::DeleteCrashReport(idx) => {
            let report = state.crash_reports.get(*idx)?;
            Some(ShellControlCommand::DeleteCrashReport {
                report_id: report.report_id.clone(),
            })
        }
        InternalHitTarget::ClearCrashReports => Some(ShellControlCommand::ClearCrashReports),
        _ => None,
    }
}

/// Return `true` when `url` is a built-in `browsr://` screen rendered by the shell.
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
    let Some(route_id) = url.strip_prefix("browsr://") else {
        return false;
    };
    route_id == "home"
        || LIBRARY_ROUTES.iter().any(|(id, _)| *id == route_id)
        || SETTINGS_ROUTES.iter().any(|(id, _)| *id == route_id)
        || exception_spec(route_id).is_some()
        || ONBOARDING_ROUTES.contains(&route_id)
}

/// Hit-test a window coordinate `(x, y)` inside an active `browsr://` screen.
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
    let url = state.active_tab().map(|t| t.url.as_str())?;
    if !is_internal_url(url) {
        return None;
    }
    let palette = dummy_palette();
    let accent = [
        state.settings.accent_rgb[0],
        state.settings.accent_rgb[1],
        state.settings.accent_rgb[2],
        255,
    ];
    let mut scene = PageScene::new();
    if url == WELCOME_URL {
        build_welcome_scene(None, &mut scene, state, content_rect, &palette, accent);
    } else if url == SETTINGS_URL || url == SYNC_SETTINGS_URL {
        build_settings_scene(None, &mut scene, state, content_rect, &palette, accent);
    } else {
        build_manager_scene(url, None, &mut scene, state, content_rect, &palette, accent);
    }
    scene
        .hits
        .into_iter()
        .rev()
        .find(|hb| hb.rect.contains(x, y))
        .map(|hb| hb.target)
}

fn blur_rule_editor_if_needed(state: &mut ShellState, target: &InternalHitTarget) -> bool {
    if !matches!(target, InternalHitTarget::FocusCustomRuleInput)
        && state.custom_rule_editor_focused
    {
        state.custom_rule_editor_focused = false;
        true
    } else {
        false
    }
}

/// Apply an [`InternalHitTarget`] action, sync live chrome, and persist settings when `data_dir` is set.
pub fn apply_internal_action(state: &mut ShellState, target: InternalHitTarget) -> bool {
    let mut persist = true;
    let blurred = blur_rule_editor_if_needed(state, &target);
    match target {
        InternalHitTarget::StartBrowsing => {
            state.settings.onboarding_completed = true;
            navigate_active_tab(state, "about:blank", "New Tab");
        }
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
        InternalHitTarget::AddCustomRule => {
            if !commit_custom_rule(state) {
                return blurred;
            }
        }
        InternalHitTarget::RemoveCustomRule(idx) => {
            if idx < state.settings.content_blocking.custom_rules.len() {
                state.settings.content_blocking.custom_rules.remove(idx);
            } else {
                return blurred;
            }
        }
        InternalHitTarget::ToggleExtensionEnabled(idx) => {
            if let Some(ext) = state.extensions.get_mut(idx) {
                ext.enabled = !ext.enabled;
                persist = false;
            } else {
                return blurred;
            }
        }
        InternalHitTarget::ToggleSyncEnabled
        | InternalHitTarget::SelectSyncBackend(_)
        | InternalHitTarget::SyncNow => {
            apply_sync_action(state, target);
            persist = false;
        }
        InternalHitTarget::ChangeDownloadDir
        | InternalHitTarget::PauseDownload(_)
        | InternalHitTarget::ResumeDownload(_)
        | InternalHitTarget::CancelDownload(_)
        | InternalHitTarget::RetryDownload(_)
        | InternalHitTarget::OpenDownloadFolder(_) => {
            persist = false;
        }
        InternalHitTarget::ClearFinishedDownloads => {
            state.downloads.retain(|d| {
                !matches!(
                    d.state,
                    DownloadState::Completed
                        | DownloadState::Failed { .. }
                        | DownloadState::Canceled
                )
            });
            persist = false;
        }
        InternalHitTarget::RevokeSitePermission(idx) => {
            if idx < state.stored_permissions.len() {
                state.stored_permissions.remove(idx);
                persist = false;
            } else {
                return blurred;
            }
        }
        InternalHitTarget::ClearSitePermissions => {
            if !state.stored_permissions.is_empty() {
                state.stored_permissions.clear();
                persist = false;
            } else {
                return blurred;
            }
        }
        InternalHitTarget::DeleteCrashReport(_)
        | InternalHitTarget::ClearCrashReports
        | InternalHitTarget::SelectReportCategory(_) => {
            if !apply_diagnostics_action(state, target) {
                return blurred;
            }
            persist = false;
        }
        other => apply_settings_action(state, other),
    }
    state.sync_from_settings();
    if persist && let Some(dir) = state.data_dir.as_deref() {
        let _ = save_settings(dir, &state.settings);
    }
    true
}

fn apply_settings_action(state: &mut ShellState, target: InternalHitTarget) {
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

fn apply_diagnostics_action(state: &mut ShellState, target: InternalHitTarget) -> bool {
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

fn apply_sync_action(state: &mut ShellState, target: InternalHitTarget) {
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
                state.sync_ui.sync_now_count = state.sync_ui.sync_now_count.saturating_add(1);
                state.sync_ui.status_text = format!("Synced #{}", state.sync_ui.sync_now_count);
            } else {
                state.sync_ui.status_text = "Enable opt-in sync first".to_owned();
            }
        }
        _ => {}
    }
}

/// Handle keyboard input when the custom Adblock rule editor on `browsr://settings` is focused.
pub fn handle_internal_key(
    state: &mut ShellState,
    text: Option<&str>,
    is_backspace: bool,
    is_enter: bool,
    is_escape: bool,
) -> bool {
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
            let _ = save_settings(dir, &state.settings);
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

fn commit_custom_rule(state: &mut ShellState) -> bool {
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

fn navigate_active_tab(state: &mut ShellState, url: &str, title: &str) {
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
        if let Some(ws_id) = state.active_workspace().map(|ws| ws.id.clone()) {
            let _ = state.switch_to(&profile_id, &ws_id, Some(tab_id));
        }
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
        let _ = save_settings(dir, &state.settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{SidebarMode, ThemeMode};
    use axp_browser_proto::{ACCENT_SWATCHES, BrowserSettings, load_settings};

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
        let mut scene = PageScene::new();
        let palette = dummy_palette();
        let url = state.active_tab().map(|t| t.url.as_str()).unwrap_or("");
        if url == WELCOME_URL {
            build_welcome_scene(
                None,
                &mut scene,
                state,
                content_area(),
                &palette,
                [8, 105, 95, 255],
            );
        } else {
            build_settings_scene(
                None,
                &mut scene,
                state,
                content_area(),
                &palette,
                [8, 105, 95, 255],
            );
        }
        scene
            .hits
            .into_iter()
            .find(|hb| &hb.target == target)
            .map(|hb| hb.rect)
            .expect("target rect")
    }

    #[test]
    fn welcome_hit_testing_and_start_browsing_persists() {
        let dir = std::env::temp_dir().join(format!("browsr-internal-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let settings = BrowserSettings::default();
        let mut state = ShellState::with_settings("default", None, settings, Some(dir.clone()));
        state.apply_host_tab_sync(
            &[(10, "Welcome".to_owned(), WELCOME_URL.to_owned())],
            Some(10),
        );
        assert_eq!(
            state.active_tab().map(|t| t.url.as_str()),
            Some(WELCOME_URL)
        );

        let layout_rect = find_hit(
            &state,
            &InternalHitTarget::SelectLayout(LayoutPreference::TabsOnTop),
        );
        let (lx, ly) = center(layout_rect);
        let hit = hit_test_internal_page(&state, content_area(), lx, ly);
        assert_eq!(
            hit,
            Some(InternalHitTarget::SelectLayout(LayoutPreference::TabsOnTop))
        );
        assert!(apply_internal_action(&mut state, hit.expect("hit")));
        assert_eq!(state.sidebar_mode, SidebarMode::TopTabStrip);

        let accent = ACCENT_SWATCHES[1];
        let accent_rect = find_hit(&state, &InternalHitTarget::SelectAccent(accent));
        let (ax, ay) = center(accent_rect);
        let hit = hit_test_internal_page(&state, content_area(), ax, ay);
        assert!(apply_internal_action(&mut state, hit.expect("hit")));
        assert_eq!(state.settings.accent_rgb, accent);

        let start_rect = find_hit(&state, &InternalHitTarget::StartBrowsing);
        let (sx, sy) = center(start_rect);
        let hit = hit_test_internal_page(&state, content_area(), sx, sy);
        assert!(apply_internal_action(&mut state, hit.expect("hit")));
        assert!(state.settings.onboarding_completed);
        assert_eq!(
            state.active_tab().map(|t| t.url.as_str()),
            Some("about:blank")
        );

        let loaded = load_settings(&dir).expect("load persisted settings");
        assert!(loaded.onboarding_completed);
        assert_eq!(loaded.layout, LayoutPreference::TabsOnTop);
        assert_eq!(loaded.accent_rgb, accent);
        let _ = std::fs::remove_dir_all(&dir);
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

        assert!(apply_internal_action(
            &mut state,
            InternalHitTarget::SelectSettingsCategory(SettingsCategory::ContentBlocking)
        ));
        let input_rect = find_hit(&state, &InternalHitTarget::FocusCustomRuleInput);
        let (ix, iy) = center(input_rect);
        let input_hit = hit_test_internal_page(&state, content_area(), ix, iy).expect("input hit");
        assert!(apply_internal_action(&mut state, input_hit));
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
}
