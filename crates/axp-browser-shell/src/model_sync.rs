//! Host tab reconciliation and overlay toggle helpers on [`ShellState`].

use std::collections::HashMap;

use axp_browser_proto::{
    BrokenSiteCategory, BrowserSettings, SettingsCategory, ShellControlCommand,
};

use crate::ai_drawer::AiDrawerState;
use crate::context_menu::ContextMenuState;
use crate::devtools::DevToolsState;
use crate::internal_pages::SyncSettingsUiState;
use crate::model::{
    FindBarState, GlanceModal, OmniboxState, ProfileContainer, ProfileMeta, ShellState,
    SidebarMode, SplitNode, TabItem, ThemeMode, Workspace,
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
}
