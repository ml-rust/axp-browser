//! Host tab reconciliation and overlay toggle helpers on [`ShellState`].

use std::collections::HashMap;

use axp_browser_proto::{
    BrokenSiteCategory, BrowserSettings, DownloadProgressEvent, SettingsCategory,
    ShellControlCommand, ThemePreference,
};
use serde_json::Value;

use crate::ai_drawer::AiDrawerState;
use crate::bookmarks::BookmarkEntry;
use crate::context_menu::ContextMenuState;
use crate::daily_data::{DownloadEntry, HistoryEntry};
use crate::devtools::DevToolsState;
use crate::internal_pages::SyncSettingsUiState;
use crate::model::{
    FindBarState, GlanceModal, OmniboxState, ProfileContainer, ProfileMeta, ShellState,
    SidebarMode, SplitAxis, SplitNode, TabItem, ThemeMode, Workspace,
};
use crate::palette::CommandPalette;
use crate::route_nav::RouteNavState;
use crate::shell::permissions::PermissionQueue;
use crate::tokens::{ProfileSwitcherState, derive_initials, derive_tint_rgb};

impl ShellState {
    /// Create a host-backed [`ShellState`] for the `"default"` profile with zero fabricated tabs.
    #[must_use]
    pub fn new_host_backed() -> Self {
        Self::new_host_backed_for_profile("default")
    }

    /// Create a host-backed [`ShellState`] for `profile_id` with zero fabricated tabs.
    ///
    /// Tab creation and closure emit [`ShellControlCommand`] requests via
    /// [`Self::drain_control_commands`] and await authoritative updates from
    /// [`Self::reconcile_host_tabs`] / [`Self::apply_host_tab_sync`].
    #[must_use]
    pub fn new_host_backed_for_profile(profile_id: &str) -> Self {
        let settings = BrowserSettings {
            onboarding_completed: true,
            ..BrowserSettings::default()
        };
        let accent_rgb = settings.accent_rgb;
        let workspace = Workspace {
            id: "main".to_owned(),
            name: "Main".to_owned(),
            tabs: Vec::new(),
            active_tab_id: None,
            split_layout: None,
        };
        let profile = ProfileContainer {
            meta: ProfileMeta {
                id: profile_id.to_owned(),
                display_name: profile_id.to_owned(),
                initials: derive_initials(profile_id),
                accent_rgb,
                tint_rgb: derive_tint_rgb(accent_rgb),
                is_ephemeral: false,
            },
            workspaces: vec![workspace],
            active_workspace_id: "main".to_owned(),
        };
        let mut state = Self {
            profiles: vec![profile],
            active_profile_id: profile_id.to_owned(),
            sidebar_mode: SidebarMode::default(),
            theme_mode: ThemeMode::default(),
            omnibox: OmniboxState::default(),
            find_bar: FindBarState::default(),
            devtools: DevToolsState::default(),
            command_palette: CommandPalette::default(),
            glance: None,
            profile_switcher: ProfileSwitcherState::default(),
            settings,
            data_dir: None,
            active_settings_category: SettingsCategory::Appearance,
            custom_rule_input: String::new(),
            custom_rule_editor_focused: false,
            scroll_offsets: HashMap::new(),
            tab_zoom_milli: HashMap::new(),
            bookmarks: Vec::new(),
            history: Vec::new(),
            downloads: Vec::new(),
            saved_logins: Vec::new(),
            extensions: Vec::new(),
            ai_drawer: AiDrawerState::new(),
            sync_ui: SyncSettingsUiState::default(),
            context_menu: ContextMenuState::default(),
            popovers: crate::popovers::PopoverStack::new(),
            modal_dialog: crate::dialogs::ModalDialogState::new(),
            toasts: crate::exceptions::ToastQueue::new(),
            onboarding: crate::internal_pages::OnboardingState::default(),
            agent_sessions: crate::agent_sessions::AgentSessionController::new(),
            devtools_workspace: crate::devtools_suite::DevToolsWorkspace::new(),
            permissions: PermissionQueue::new(),
            autoplay_blocked: None,
            stored_permissions: Vec::new(),
            crash_reports: Vec::new(),
            report_site_category: BrokenSiteCategory::Layout,
            report_site_url: None,
            update_ready: None,
            route_nav: RouteNavState::default(),
            last_copied_url: None,
            internal_page_scroll_y: 0,
            wheel_pixel_accum: 0.0,
            host_backed: true,
            pending_control_commands: Vec::new(),
        };
        state.sync_from_settings();
        state
    }

    /// Return `true` when this state defers tab ID allocation and lifecycle mutations to the host.
    #[must_use]
    pub const fn is_host_backed(&self) -> bool {
        self.host_backed
    }

    /// Drain pending [`ShellControlCommand`] requests emitted in host-backed mode.
    pub fn drain_control_commands(&mut self) -> Vec<ShellControlCommand> {
        std::mem::take(&mut self.pending_control_commands)
    }

    /// Reconcile displayed tabs with authoritative host tabs without emitting echo commands.
    pub fn reconcile_host_tabs(
        &mut self,
        tabs: &[(u64, String, String)],
        active_tab_id: Option<u64>,
    ) {
        self.apply_host_tab_sync(tabs, active_tab_id);
    }

    /// Reconcile displayed tabs with authoritative host tabs without emitting echo commands.
    pub fn apply_host_tab_sync(
        &mut self,
        tabs: &[(u64, String, String)],
        active_tab_id: Option<u64>,
    ) {
        let synced_url = {
            let Some(ws) = self.active_workspace_mut() else {
                return;
            };
            let mut next_tabs = Vec::with_capacity(tabs.len());
            for (tab_id, title, url) in tabs {
                let prev = ws.tabs.iter().find(|t| t.tab_id == *tab_id);
                next_tabs.push(TabItem {
                    tab_id: *tab_id,
                    title: title.clone(),
                    url: url.clone(),
                    is_pinned: prev.is_some_and(|t| t.is_pinned),
                    tls_secure: url.starts_with("https://"),
                    agent_active: prev.is_some_and(|t| t.agent_active),
                });
            }
            let valid = |id: u64| next_tabs.iter().any(|t| t.tab_id == id);
            ws.active_tab_id = active_tab_id
                .filter(|id| valid(*id))
                .or(ws.active_tab_id.filter(|id| valid(*id)))
                .or_else(|| next_tabs.first().map(|t| t.tab_id));
            let mut layout = ws.split_layout.take();
            for old in &ws.tabs {
                if !valid(old.tab_id) {
                    layout = layout.and_then(|t| t.remove_tab(old.tab_id));
                }
            }
            ws.split_layout =
                layout.or_else(|| ws.active_tab_id.map(|tab_id| SplitNode::Leaf { tab_id }));
            ws.tabs = next_tabs;
            ws.active_tab_id
                .and_then(|id| ws.tabs.iter().find(|t| t.tab_id == id))
                .map(|t| t.url.clone())
        };
        if let Some(next_url) = &synced_url
            && self.omnibox.text != *next_url
        {
            self.internal_page_scroll_y = 0;
        }
        if !self.omnibox.focused {
            let next = synced_url.unwrap_or_default();
            self.omnibox.input.set_text(next.clone());
            self.omnibox.text = next;
        }
    }

    /// Cycle the sidebar layout mode.
    pub fn toggle_sidebar(&mut self) -> SidebarMode {
        self.cycle_tab_layout()
    }

    /// Toggle visibility of the command palette.
    pub fn toggle_command_palette(&mut self) -> bool {
        self.command_palette.open = !self.command_palette.open;
        if !self.command_palette.open {
            self.command_palette.query.clear();
        }
        self.command_palette.open
    }

    /// Toggle visibility of the find bar.
    pub fn toggle_find_bar(&mut self) -> bool {
        self.find_bar.open = !self.find_bar.open;
        self.find_bar.open
    }

    /// Toggle visibility of the developer tools drawer.
    pub fn toggle_devtools(&mut self) -> bool {
        self.devtools.open = !self.devtools.open;
        self.devtools.open
    }

    /// Open the Glance preview modal with `url` and `title`.
    pub fn open_glance(&mut self, url: &str, title: &str) {
        self.glance = Some(GlanceModal {
            url: url.to_owned(),
            title: title.to_owned(),
        });
    }

    /// Close the Glance preview modal if open.
    pub fn close_glance(&mut self) {
        self.glance = None;
    }

    /// Cycle between regular top tabs and sidebar tab layouts.
    pub fn cycle_tab_layout(&mut self) -> SidebarMode {
        self.sidebar_mode = match self.sidebar_mode {
            SidebarMode::TopTabStrip => SidebarMode::VerticalExpanded,
            SidebarMode::VerticalExpanded => SidebarMode::VerticalCompact,
            SidebarMode::VerticalCompact => SidebarMode::AutoHide,
            SidebarMode::AutoHide => SidebarMode::TopTabStrip,
        };
        self.sidebar_mode
    }

    /// Idempotently reconcile a host `HostEvent::StateSnapshot` payload into [`ShellState`].
    ///
    /// Unknown URIs and malformed/unexpected JSON payloads are ignored gracefully.
    pub fn reconcile_state_snapshot(&mut self, uri: &str, revision: u64, payload_json: &str) {
        let Ok(value) = serde_json::from_str::<Value>(payload_json) else {
            return;
        };
        if !value.is_object() {
            return;
        }
        match uri {
            "state://browser/tabs" => self.apply_tabs_snapshot(&value),
            "state://browser/bookmarks" => self.apply_bookmarks_snapshot(&value),
            "state://browser/history" => self.apply_history_snapshot(&value),
            "state://browser/tab_groups" => {
                let _ = value.get("tab_groups").and_then(Value::as_array);
            }
            "state://browser/workspaces" => self.apply_workspaces_snapshot(&value),
            "state://browser/downloads" => self.apply_downloads_snapshot(&value),
            "state://browser/settings" => self.apply_settings_snapshot(&value),
            "state://browser/ui" => self.apply_ui_snapshot(&value),
            "state://browser/profiles" => self.apply_profiles_snapshot(&value),
            "state://browser/sync" => self.apply_sync_snapshot(revision, &value),
            _ => {}
        }
    }

    fn apply_tabs_snapshot(&mut self, value: &Value) {
        let Some(items) = value.get("tabs").and_then(Value::as_array) else {
            return;
        };
        let existing_titles: HashMap<u64, String> = self
            .active_workspace()
            .map(|ws| {
                ws.tabs
                    .iter()
                    .map(|t| (t.tab_id, t.title.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let mut tabs = Vec::with_capacity(items.len());
        for item in items {
            let Some(tab_id) = item.get("tab_id").and_then(Value::as_u64) else {
                continue;
            };
            let url = item
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| existing_titles.get(&tab_id).cloned())
                .unwrap_or_else(|| url.clone());
            tabs.push((tab_id, title, url));
        }
        let active_tab_id = value.get("active_tab_id").and_then(Value::as_u64);
        self.apply_host_tab_sync(&tabs, active_tab_id);
    }

    fn apply_bookmarks_snapshot(&mut self, value: &Value) {
        let Some(items) = value.get("bookmarks").and_then(Value::as_array) else {
            return;
        };
        let mut next = Vec::with_capacity(items.len());
        for item in items {
            let Some(url) = item.get("url").and_then(Value::as_str) else {
                continue;
            };
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(url)
                .to_owned();
            let folder = item
                .get("folder_id")
                .or_else(|| item.get("folder"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            next.push(BookmarkEntry {
                title,
                url: url.to_owned(),
                folder,
            });
        }
        self.bookmarks = next;
    }

    fn apply_history_snapshot(&mut self, value: &Value) {
        let Some(items) = value.get("entries").and_then(Value::as_array) else {
            return;
        };
        let mut next = Vec::with_capacity(items.len());
        for item in items {
            let Some(url) = item.get("url").and_then(Value::as_str) else {
                continue;
            };
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(url)
                .to_owned();
            let visited_at_secs = item
                .get("visited_at_millis")
                .and_then(Value::as_u64)
                .map(|ms| ms / 1000)
                .or_else(|| item.get("visited_at_secs").and_then(Value::as_u64))
                .unwrap_or(0);
            next.push(HistoryEntry {
                title,
                url: url.to_owned(),
                visited_at_secs,
            });
        }
        self.history = next;
    }

    fn apply_workspaces_snapshot(&mut self, value: &Value) {
        let Some(items) = value.get("workspaces").and_then(Value::as_array) else {
            return;
        };
        let Some(profile) = self.active_profile_mut() else {
            return;
        };
        let mut active_id: Option<String> = None;
        for item in items {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_owned();
            if item.get("active").and_then(Value::as_bool) == Some(true) {
                active_id = Some(id.to_owned());
            }
            if let Some(existing) = profile.workspaces.iter_mut().find(|w| w.id == id) {
                existing.name = name;
            } else {
                profile.workspaces.push(Workspace {
                    id: id.to_owned(),
                    name,
                    tabs: Vec::new(),
                    active_tab_id: None,
                    split_layout: None,
                });
            }
        }
        if let Some(id) = active_id {
            profile.active_workspace_id = id;
        }
    }

    fn apply_downloads_snapshot(&mut self, value: &Value) {
        if value.get("busy").and_then(Value::as_bool) == Some(true) {
            return;
        }
        let Some(items) = value.get("downloads").and_then(Value::as_array) else {
            return;
        };
        let mut next = Vec::with_capacity(items.len());
        for item in items {
            if let Ok(ev) = serde_json::from_value::<DownloadProgressEvent>(item.clone()) {
                next.push(DownloadEntry::from_progress_event(&ev));
            }
        }
        self.downloads = next;
    }

    fn apply_settings_snapshot(&mut self, value: &Value) {
        if let Some(settings_val) = value.get("settings")
            && settings_val.is_object()
            && let Ok(settings) = serde_json::from_value::<BrowserSettings>(settings_val.clone())
        {
            self.apply_settings(settings);
            return;
        }
        if let Some(theme_dark) = value.get("theme_dark").and_then(Value::as_bool) {
            self.theme_mode = if theme_dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            };
            self.settings.theme = if theme_dark {
                ThemePreference::Dark
            } else {
                ThemePreference::Light
            };
        }
        if let Some(entries) = value.get("settings").and_then(Value::as_array) {
            for entry in entries {
                let Some(key) = entry.get("key").and_then(Value::as_str) else {
                    continue;
                };
                let Some(val) = entry.get("value") else {
                    continue;
                };
                match key {
                    "default_zoom_percent" => {
                        if let Some(z) = val.as_u64().and_then(|v| u16::try_from(v).ok()) {
                            self.settings.default_zoom_percent = z;
                        }
                    }
                    "show_home_button" => {
                        if let Some(b) = val.as_bool() {
                            self.settings.show_home_button = b;
                        }
                    }
                    "home_url" => {
                        if let Some(s) = val.as_str() {
                            self.settings.home_url = s.to_owned();
                        }
                    }
                    "ask_download_location" => {
                        if let Some(b) = val.as_bool() {
                            self.settings.ask_download_location = b;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn apply_ui_snapshot(&mut self, value: &Value) {
        if let Some(map) = value.get("tab_zoom_milli").and_then(Value::as_object) {
            self.tab_zoom_milli.clear();
            for (k, v) in map {
                if let (Ok(tab_id), Some(zoom)) = (
                    k.parse::<u64>(),
                    v.as_i64().and_then(|n| i32::try_from(n).ok()),
                ) {
                    self.tab_zoom_milli.insert(tab_id, zoom);
                }
            }
        } else if let (Some(tab_id), Some(zoom)) = (
            value.get("tab_id").and_then(Value::as_u64),
            value
                .get("zoom_milli")
                .and_then(Value::as_i64)
                .and_then(|n| i32::try_from(n).ok()),
        ) {
            self.tab_zoom_milli.insert(tab_id, zoom);
        }

        let want_split = value
            .get("split_pane_enabled")
            .and_then(Value::as_bool)
            .or_else(|| {
                value
                    .get("split_pane_windows")
                    .and_then(Value::as_array)
                    .map(|arr| !arr.is_empty())
            });
        let Some(enable_split) = want_split else {
            return;
        };
        if let Some(ws) = self.active_workspace_mut() {
            if enable_split {
                if !matches!(ws.split_layout, Some(SplitNode::Split { .. }))
                    && let Some(first_id) = ws
                        .active_tab_id
                        .or_else(|| ws.tabs.first().map(|t| t.tab_id))
                {
                    let second_id = ws
                        .tabs
                        .iter()
                        .find(|t| t.tab_id != first_id)
                        .map_or(first_id, |t| t.tab_id);
                    ws.split_layout = Some(SplitNode::Split {
                        axis: SplitAxis::Horizontal,
                        ratio: 0.5,
                        first: Box::new(SplitNode::Leaf { tab_id: first_id }),
                        second: Box::new(SplitNode::Leaf { tab_id: second_id }),
                    });
                }
            } else {
                ws.split_layout = None;
            }
        }
    }

    fn apply_profiles_snapshot(&mut self, value: &Value) {
        let Some(items) = value.get("profiles").and_then(Value::as_array) else {
            return;
        };
        let accent_rgb = self.settings.accent_rgb;
        for item in items {
            let Some(profile_id) = item.get("profile_id").and_then(Value::as_str) else {
                continue;
            };
            if self.profiles.iter().any(|p| p.meta.id == profile_id) {
                continue;
            }
            self.profiles.push(ProfileContainer {
                meta: ProfileMeta {
                    id: profile_id.to_owned(),
                    display_name: profile_id.to_owned(),
                    initials: derive_initials(profile_id),
                    accent_rgb,
                    tint_rgb: derive_tint_rgb(accent_rgb),
                    is_ephemeral: false,
                },
                workspaces: vec![Workspace {
                    id: "main".to_owned(),
                    name: "Main".to_owned(),
                    tabs: Vec::new(),
                    active_tab_id: None,
                    split_layout: None,
                }],
                active_workspace_id: "main".to_owned(),
            });
        }
    }

    fn apply_sync_snapshot(&mut self, revision: u64, value: &Value) {
        if let Some(mode) = value.get("mode").and_then(Value::as_str) {
            self.sync_ui.enabled = mode == "enabled";
            let local_seq = value.get("local_seq").and_then(Value::as_u64).unwrap_or(0);
            self.sync_ui.status_text = match mode {
                "enabled" => format!("Synced (rev {revision}, seq {local_seq})"),
                "disabled" => "Disabled (local only)".to_owned(),
                other => format!("{other} (rev {revision})"),
            };
        } else {
            self.sync_ui.status_text = format!("Synced (rev {revision})");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_backed_state_never_mints_local_tab_ids() {
        let mut state = ShellState::new_host_backed();
        assert!(state.is_host_backed());
        let ws = state.active_workspace().expect("main workspace");
        assert!(ws.tabs.is_empty());
        assert_eq!(ws.active_tab_id, None);
        assert_eq!(ws.split_layout, None);

        let pending_id = state.open_tab("Ignored", "https://example.com");
        assert_eq!(pending_id, 0);
        assert!(state.active_workspace().expect("ws").tabs.is_empty());
        assert_eq!(
            state.drain_control_commands(),
            vec![ShellControlCommand::CreateTab {
                url: Some("https://example.com".to_owned()),
            }]
        );

        assert!(!state.close_tab(42));
        assert_eq!(
            state.drain_control_commands(),
            vec![ShellControlCommand::CloseTab { tab_id: 42 }]
        );

        state.reconcile_host_tabs(
            &[(42, "Example".to_owned(), "https://example.com".to_owned())],
            Some(42),
        );
        assert_eq!(state.active_tab().map(|t| t.tab_id), Some(42));
        assert_eq!(state.omnibox.text, "https://example.com");
    }

    #[test]
    fn reconcile_state_snapshot_updates_tabs_and_preserves_titles() {
        let mut state = ShellState::new_host_backed();
        state.reconcile_host_tabs(
            &[(10, "Docs".to_owned(), "https://old.example".to_owned())],
            Some(10),
        );
        let payload = r#"{
            "active_tab_id": 11,
            "tabs": [
                {"tab_id": 10, "profile_id": "default", "url": "https://new.example", "revision": 2, "control_generation": 1},
                {"tab_id": 11, "profile_id": "default", "url": "https://rust-lang.org", "revision": 3, "control_generation": 1}
            ],
            "total_count": 2
        }"#;
        state.reconcile_state_snapshot("state://browser/tabs", 3, payload);
        let ws = state.active_workspace().expect("ws");
        assert_eq!(ws.tabs.len(), 2);
        assert_eq!(ws.tabs[0].title, "Docs");
        assert_eq!(ws.tabs[0].url, "https://new.example");
        assert_eq!(ws.active_tab_id, Some(11));
        assert_eq!(state.omnibox.text, "https://rust-lang.org");
    }

    #[test]
    fn reconcile_state_snapshot_updates_bookmarks_history_and_settings() {
        let mut state = ShellState::new_host_backed();
        let bookmarks = r#"{
            "bookmarks": [
                {"id": "b1", "title": "AXP", "url": "https://axp.dev", "folder_id": "dev", "order": 0, "created_at_millis": 1000}
            ],
            "total_count": 1
        }"#;
        state.reconcile_state_snapshot("state://browser/bookmarks", 4, bookmarks);
        assert_eq!(state.bookmarks.len(), 1);
        assert_eq!(state.bookmarks[0].title, "AXP");
        assert_eq!(state.bookmarks[0].folder.as_deref(), Some("dev"));

        let history = r#"{
            "entries": [
                {"id": 1, "url": "https://example.org", "title": "Org", "visited_at_millis": 55000, "visit_count": 2, "closed": false}
            ],
            "total_count": 1
        }"#;
        state.reconcile_state_snapshot("state://browser/history", 5, history);
        assert_eq!(state.history.len(), 1);
        assert_eq!(state.history[0].visited_at_secs, 55);

        let settings = r#"{
            "settings": [
                {"key": "default_zoom_percent", "value": 125, "category": "appearance", "updated_at_millis": 100},
                {"key": "show_home_button", "value": true, "category": "general", "updated_at_millis": 100}
            ],
            "theme_dark": true,
            "javascript_enabled": true,
            "do_not_track": false
        }"#;
        state.reconcile_state_snapshot("state://browser/settings", 6, settings);
        assert_eq!(state.theme_mode, ThemeMode::Dark);
        assert_eq!(state.settings.theme, ThemePreference::Dark);
        assert_eq!(state.settings.default_zoom_percent, 125);
        assert!(state.settings.show_home_button);
    }

    #[test]
    fn reconcile_state_snapshot_updates_downloads_and_sync_and_ignores_malformed() {
        let mut state = ShellState::new_host_backed();
        let dl_payload = r#"{
            "downloads": [{
                "id": 7,
                "url": "https://example.com/file.bin",
                "filename": "file.bin",
                "dest_path": "/tmp/file.bin",
                "bytes_received": 512,
                "total_bytes": 1024,
                "speed_bps": 128,
                "state": {"state": "in_progress"}
            }],
            "total_count": 1
        }"#;
        state.reconcile_state_snapshot("state://browser/downloads", 7, dl_payload);
        assert_eq!(state.downloads.len(), 1);
        assert_eq!(state.downloads[0].id, 7);
        assert_eq!(state.downloads[0].status, "In Progress");

        let sync_payload = r#"{
            "feature_enabled": true,
            "configured": true,
            "mode": "enabled",
            "local_seq": 12,
            "persisted_segments": [],
            "tag_counter": 5,
            "tracked_devices": 1
        }"#;
        state.reconcile_state_snapshot("state://browser/sync", 8, sync_payload);
        assert!(state.sync_ui.enabled);
        assert_eq!(state.sync_ui.status_text, "Synced (rev 8, seq 12)");

        // Malformed and unknown payloads are ignored without panicking or mutating state.
        state.reconcile_state_snapshot("state://browser/bookmarks", 9, "{not-json");
        state.reconcile_state_snapshot("state://browser/unknown", 10, "{}");
        state.reconcile_state_snapshot("state://browser/sync", 11, "[]");
        assert!(state.sync_ui.enabled);
        assert_eq!(state.downloads.len(), 1);
    }

    #[test]
    fn reconcile_settings_object_preserves_system_theme_and_all_fields() {
        let mut state = ShellState::new_host_backed();
        let mut expected = BrowserSettings {
            theme: ThemePreference::System,
            search_engine: axp_browser_proto::SearchEngine::Brave,
            layout: axp_browser_proto::LayoutPreference::TabsOnTop,
            accent_rgb: [16, 128, 224],
            default_zoom_percent: 120,
            ..BrowserSettings::default()
        };
        expected.content_blocking.shield_mode = axp_browser_proto::ShieldMode::Strict;
        let payload = serde_json::json!({
            "settings": expected,
            "theme_dark": false,
            "javascript_enabled": true,
            "do_not_track": false,
        })
        .to_string();

        state.reconcile_state_snapshot("state://browser/settings", 12, &payload);
        assert_eq!(state.settings.theme, ThemePreference::System);
        assert_eq!(state.theme_mode, ThemeMode::System);
        assert_eq!(
            state.settings.search_engine,
            axp_browser_proto::SearchEngine::Brave
        );
        assert_eq!(state.sidebar_mode, SidebarMode::TopTabStrip);
        assert_eq!(state.settings.accent_rgb, [16, 128, 224]);
        assert_eq!(
            state.active_profile().expect("profile").meta.accent_rgb,
            [16, 128, 224]
        );
        assert_eq!(
            state.settings.content_blocking.shield_mode,
            axp_browser_proto::ShieldMode::Strict
        );
        assert_eq!(state.settings.default_zoom_percent, 120);
    }

    #[test]
    fn reconcile_ui_snapshot_updates_zoom_and_split_pane() {
        let mut state = ShellState::new_host_backed();
        state.reconcile_host_tabs(
            &[
                (1, "One".to_owned(), "https://one.example".to_owned()),
                (2, "Two".to_owned(), "https://two.example".to_owned()),
            ],
            Some(1),
        );

        let ui_on = r#"{
            "tab_id": 1,
            "zoom_milli": 1250,
            "window_id": 1,
            "split_pane_enabled": true,
            "tab_zoom_milli": { "1": 1250 },
            "split_pane_windows": [1]
        }"#;
        state.reconcile_state_snapshot("state://browser/ui", 13, ui_on);
        assert_eq!(state.tab_zoom_milli.get(&1), Some(&1250));
        assert!(matches!(
            state.active_workspace().expect("ws").split_layout,
            Some(SplitNode::Split { .. })
        ));

        let ui_off = r#"{
            "tab_id": 1,
            "zoom_milli": 1000,
            "window_id": 1,
            "split_pane_enabled": false,
            "tab_zoom_milli": { "1": 1000 },
            "split_pane_windows": []
        }"#;
        state.reconcile_state_snapshot("state://browser/ui", 14, ui_off);
        assert_eq!(state.tab_zoom_milli.get(&1), Some(&1000));
        assert!(state.active_workspace().expect("ws").split_layout.is_none());
    }
}
