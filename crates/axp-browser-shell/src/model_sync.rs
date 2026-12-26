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

/// Return the text to display inside the omnibox for `url`.
///
/// Blank and home pages (`""`, `about:blank`, `browsr://home`) keep the omnibox empty so the
/// placeholder `"Search or enter address"` renders instead of internal URL chrome.
#[must_use]
pub(crate) fn omnibox_display_url(url: &str) -> &str {
    let trimmed = url.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("about:blank")
        || trimmed.eq_ignore_ascii_case("browsr://home")
    {
        ""
    } else {
        url
    }
}

fn is_placeholder_title(title: &str, url: &str) -> bool {
    let t = title.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("about:blank") || t.eq_ignore_ascii_case("loading") {
        return true;
    }
    t.eq_ignore_ascii_case("new tab") && !omnibox_display_url(url).is_empty()
}

/// Derive a human-readable tab title from `raw_title` or `url` when the title is empty or stale.
#[must_use]
pub(crate) fn derive_tab_title(raw_title: Option<&str>, url: &str) -> String {
    if let Some(title) = raw_title
        && !is_placeholder_title(title, url)
    {
        return title.trim().to_owned();
    }
    let trimmed = url.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("about:blank")
        || trimmed.eq_ignore_ascii_case("browsr://home")
    {
        return "New Tab".to_owned();
    }
    if let Some(rest) = trimmed
        .get(..9)
        .filter(|p| p.eq_ignore_ascii_case("browsr://"))
        .and_then(|_| trimmed.get(9..))
    {
        let route = rest
            .split(['#', '?', '/'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        return match route.as_str() {
            "" | "home" => "New Tab".to_owned(),
            "settings" => "Settings".to_owned(),
            "bookmarks" => "Bookmarks".to_owned(),
            "history" => "History".to_owned(),
            "downloads" => "Downloads".to_owned(),
            "extensions" => "Extensions".to_owned(),
            "passwords" => "Passwords".to_owned(),
            "crashes" => "Crashes".to_owned(),
            "report" => "Report a site".to_owned(),
            "welcome" => "Welcome".to_owned(),
            other => {
                let mut chars = other.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                    None => "New Tab".to_owned(),
                }
            }
        };
    }
    if let Some(host) = extract_url_host(trimmed) {
        return host;
    }
    trimmed.to_owned()
}

fn extract_url_host(url: &str) -> Option<String> {
    let scheme_len = if url.len() >= 8 && url[..8].eq_ignore_ascii_case("https://") {
        8
    } else if url.len() >= 7 && url[..7].eq_ignore_ascii_case("http://") {
        7
    } else {
        return None;
    };
    let rest = &url[scheme_len..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let host = if host_port.starts_with('[') {
        host_port
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    };
    let stripped = host
        .strip_prefix("www.")
        .or_else(|| host.strip_prefix("WWW."))
        .unwrap_or(host);
    (!stripped.is_empty()).then(|| stripped.to_owned())
}

fn normalize_dedup_internal_route(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let rest = trimmed
        .get(..9)
        .filter(|p| p.eq_ignore_ascii_case("browsr://"))
        .and_then(|_| trimmed.get(9..))?;
    let route = rest
        .split(['#', '?', '/'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if route.is_empty() || route == "home" || route == "welcome" {
        None
    } else {
        Some(route)
    }
}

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
            home_search: crate::model::HomeSearchState::default(),
            find_bar: FindBarState::default(),
            devtools: DevToolsState::default(),
            command_palette: CommandPalette::default(),
            glance: None,
            profile_switcher: ProfileSwitcherState::default(),
            settings,
            extra_settings: crate::model::DesktopExtraSettings::default(),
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
            internal_nav_scroll_y: 0.0,
            internal_page_filter: String::new(),
            internal_page_filter_focused: false,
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

    /// Open `browsr://home` in a new tab with an empty, auto-focused omnibox.
    pub fn open_new_home_tab(&mut self) {
        self.reset_internal_page_view_state();
        self.home_search.focused = false;
        self.home_search.input.clear_preedit();
        self.omnibox.text.clear();
        self.omnibox.input.set_text(String::new());
        self.omnibox.focused = true;
        self.pending_control_commands
            .push(ShellControlCommand::CreateTab {
                url: Some("browsr://home".to_owned()),
            });
    }

    /// Focus an already-open internal manager/settings tab or request creating a new tab.
    pub(crate) fn open_or_focus_tab(&mut self, url: &str) -> u64 {
        if let Some(route) = normalize_dedup_internal_route(url) {
            let existing_id = self.active_workspace().and_then(|ws| {
                ws.tabs.iter().find_map(|t| {
                    (normalize_dedup_internal_route(&t.url).as_deref() == Some(route.as_str()))
                        .then_some(t.tab_id)
                })
            });
            if let Some(tab_id) = existing_id {
                self.reset_internal_page_view_state();
                self.home_search.focused = false;
                self.home_search.input.clear_preedit();
                if let Some(ws) = self.active_workspace_mut() {
                    ws.active_tab_id = Some(tab_id);
                    if let Some(tab) = ws.tabs.iter_mut().find(|t| t.tab_id == tab_id)
                        && tab.url != url
                    {
                        tab.url = url.to_owned();
                    }
                }
                if !self.omnibox.focused {
                    let display = omnibox_display_url(url).to_owned();
                    self.omnibox.input.set_text(display.clone());
                    self.omnibox.text = display;
                }
                self.pending_control_commands
                    .push(ShellControlCommand::ActivateTab { tab_id });
                return tab_id;
            }
        }
        self.pending_control_commands
            .push(ShellControlCommand::CreateTab {
                url: (!url.is_empty()).then(|| url.to_owned()),
            });
        0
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
                let resolved_title = derive_tab_title(Some(title), url);
                next_tabs.push(TabItem {
                    tab_id: *tab_id,
                    title: resolved_title,
                    url: url.clone(),
                    is_pinned: prev.is_some_and(|t| t.is_pinned),
                    tls_secure: url.starts_with("https://"),
                    agent_active: prev.is_some_and(|t| t.agent_active),
                });
            }
            let valid = |id: u64| next_tabs.iter().any(|t| t.tab_id == id);
            let prev_active_idx = ws
                .active_tab_id
                .and_then(|id| ws.tabs.iter().position(|t| t.tab_id == id));
            let adjacent_fallback = || {
                let idx = prev_active_idx?;
                (0..idx)
                    .rev()
                    .filter_map(|i| ws.tabs.get(i).map(|t| t.tab_id))
                    .find(|id| valid(*id))
                    .or_else(|| {
                        ((idx + 1)..ws.tabs.len())
                            .filter_map(|i| ws.tabs.get(i).map(|t| t.tab_id))
                            .find(|id| valid(*id))
                    })
            };
            ws.active_tab_id = active_tab_id
                .filter(|id| valid(*id))
                .or(ws.active_tab_id.filter(|id| valid(*id)))
                .or_else(adjacent_fallback)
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
            && self.omnibox.text != omnibox_display_url(next_url)
        {
            self.reset_internal_page_view_state();
        }
        if !synced_url
            .as_deref()
            .is_some_and(|u| u.trim().eq_ignore_ascii_case("browsr://home"))
        {
            self.home_search.focused = false;
            self.home_search.input.clear_preedit();
        }
        if !self.omnibox.focused {
            let next = synced_url
                .as_deref()
                .map(omnibox_display_url)
                .unwrap_or("")
                .to_owned();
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
            "state://browser/extensions" => {
                if let Some(exts) = crate::internal_pages::parse_extensions_snapshot(&value) {
                    self.extensions = exts;
                }
            }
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
            let raw_title = item.get("title").and_then(Value::as_str);
            let fallback_prev = existing_titles
                .get(&tab_id)
                .filter(|prev| !is_placeholder_title(prev, &url))
                .map(String::as_str);
            let title = derive_tab_title(
                raw_title
                    .filter(|t| !is_placeholder_title(t, &url))
                    .or(fallback_prev),
                &url,
            );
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
        crate::internal_pages::reconcile_extra_settings(&mut self.extra_settings, value);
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
            crate::internal_pages::apply_settings_entries(&mut self.settings, entries);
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

    /// Clear internal-page scroll and filter state on route transition.
    pub(crate) fn reset_internal_page_view_state(&mut self) {
        self.internal_page_scroll_y = 0;
        self.internal_nav_scroll_y = 0.0;
        self.internal_page_filter.clear();
        self.internal_page_filter_focused = false;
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

    #[test]
    fn new_tab_home_keeps_omnibox_empty_and_derives_live_tab_title() {
        let mut state = ShellState::new_host_backed();
        state.open_new_home_tab();
        assert!(state.omnibox.focused);
        assert!(state.omnibox.text.is_empty());
        assert_eq!(
            state.drain_control_commands(),
            vec![ShellControlCommand::CreateTab {
                url: Some("browsr://home".to_owned()),
            }]
        );

        // Syncing browsr://home keeps omnibox empty even when unfocused.
        state.omnibox.focused = false;
        state.reconcile_host_tabs(
            &[(1, "about:blank".to_owned(), "browsr://home".to_owned())],
            Some(1),
        );
        assert!(state.omnibox.text.is_empty());
        assert_eq!(state.active_tab().expect("tab").title, "New Tab");

        // Navigating to Google with empty/stale "about:blank" title derives "google.com".
        let payload = r#"{
            "active_tab_id": 1,
            "tabs": [
                {"tab_id": 1, "url": "https://www.google.com/", "title": "about:blank"}
            ]
        }"#;
        state.reconcile_state_snapshot("state://browser/tabs", 2, payload);
        assert_eq!(state.active_tab().expect("tab").title, "google.com");
        assert_eq!(state.omnibox.text, "https://www.google.com/");
    }

    #[test]
    fn internal_manager_tabs_deduplicate_while_home_allows_multiple() {
        let mut state = ShellState::new_host_backed();
        state.reconcile_host_tabs(
            &[
                (1, "New Tab".to_owned(), "browsr://home".to_owned()),
                (2, "Settings".to_owned(), "browsr://settings".to_owned()),
                (3, "Bookmarks".to_owned(), "browsr://bookmarks".to_owned()),
            ],
            Some(1),
        );
        let _ = state.drain_control_commands();

        // Opening settings again focuses existing tab 2 via ActivateTab.
        let focused = state.open_tab("Settings", "browsr://settings");
        assert_eq!(focused, 2);
        assert_eq!(state.active_tab().map(|t| t.tab_id), Some(2));
        assert_eq!(
            state.drain_control_commands(),
            vec![ShellControlCommand::ActivateTab { tab_id: 2 }]
        );

        // Opening browsr://home creates a new tab (never deduplicated).
        let created = state.open_tab("New Tab", "browsr://home");
        assert_eq!(created, 0);
        assert_eq!(
            state.drain_control_commands(),
            vec![ShellControlCommand::CreateTab {
                url: Some("browsr://home".to_owned()),
            }]
        );
    }

    #[test]
    fn closing_middle_tab_focuses_adjacent_upper_tab() {
        let mut state = ShellState::new_host_backed();
        state.reconcile_host_tabs(
            &[
                (1, "One".to_owned(), "https://one.example".to_owned()),
                (2, "Two".to_owned(), "https://two.example".to_owned()),
                (3, "Three".to_owned(), "https://three.example".to_owned()),
            ],
            Some(3),
        );
        // Tab 3 closes without an explicit host active_tab_id -> focuses adjacent upper tab 2.
        state.reconcile_host_tabs(
            &[
                (1, "One".to_owned(), "https://one.example".to_owned()),
                (2, "Two".to_owned(), "https://two.example".to_owned()),
            ],
            None,
        );
        assert_eq!(state.active_tab().map(|t| t.tab_id), Some(2));
    }

    #[test]
    fn reconcile_settings_and_extensions_snapshots_sync_extra_settings_and_clears_filter_on_nav() {
        let mut state = ShellState::new_host_backed();
        state.internal_page_filter = "zoom".to_owned();
        state.internal_page_filter_focused = true;
        state.internal_nav_scroll_y = 120.0;

        let settings_payload = serde_json::json!({
            "settings": {
                "open_on_startup": "continue_session",
                "confirm_before_closing": false,
                "toolbar_density": "compact",
                "bookmarks_bar": true,
                "show_tab_previews": false,
                "restore_pinned_tabs": false,
            },
            "open_on_startup": "continue_session",
            "confirm_before_closing": false,
            "toolbar_density": "compact",
            "bookmarks_bar": true,
            "show_tab_previews": false,
            "restore_pinned_tabs": false,
        })
        .to_string();
        state.reconcile_state_snapshot("state://browser/settings", 20, &settings_payload);
        assert_eq!(state.extra_settings.open_on_startup, "continue_session");
        assert!(!state.extra_settings.confirm_before_closing);
        assert_eq!(state.extra_settings.toolbar_density, "compact");
        assert!(state.extra_settings.bookmarks_bar);
        assert!(!state.extra_settings.show_tab_previews);
        assert!(!state.extra_settings.restore_pinned_tabs);

        let ext_payload = serde_json::json!({
            "revision": 21,
            "extensions": [
                {"id": "ublock", "name": "uBlock", "version": "1.2.3", "enabled": false, "permissions": ["tabs"]},
                {"id": "minimal", "name": "Minimal", "enabled": true}
            ]
        })
        .to_string();
        state.reconcile_state_snapshot("state://browser/extensions", 21, &ext_payload);
        assert_eq!(state.extensions.len(), 2);
        assert_eq!(state.extensions[0].id, "ublock");
        assert!(!state.extensions[0].enabled);
        assert_eq!(state.extensions[1].id, "minimal");
        assert!(state.extensions[1].enabled);

        // Route change clears internal page filter and nav scroll.
        state.reconcile_host_tabs(
            &[(1, "Bookmarks".to_owned(), "browsr://bookmarks".to_owned())],
            Some(1),
        );
        assert!(state.internal_page_filter.is_empty());
        assert!(!state.internal_page_filter_focused);
        assert_eq!(state.internal_nav_scroll_y, 0.0);
    }
}
