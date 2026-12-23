//! Host-side window-independent UI state holder backed by `axp-browser-ui`.

use axp_browser_proto::ControlOwner;
use axp_browser_ui::{
    ActorOrigin, CommandDispatcher, CommandOutcome, ControlNode, ControlRegistry, DevToolsTab,
    LayoutInput, ProfileRowInput, TabLayoutItem, UiCommand, UiError, UiState,
    build_chrome_control_tree, compute_chrome_layout, opaque_control_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::server::tab_snapshot::TabSnapshot;

/// Default headless viewport width in logical pixels.
pub const DEFAULT_UI_WIDTH: u32 = 1280;
/// Default headless viewport height in logical pixels.
pub const DEFAULT_UI_HEIGHT: u32 = 800;

/// Canonical browser menu entry exposed via `browser.ui.menu_list` and `browser.ui.menu_invoke`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuEntry {
    /// Stable menu entry identifier (e.g., `"file.new_tab"`).
    pub id: String,
    /// Top-level menu group label (e.g., `"File"`, `"View"`).
    pub menu: String,
    /// User-facing menu item label.
    pub label: String,
    /// Canonical [`UiCommand`] name invoked by this entry.
    pub command: String,
    /// Optional keyboard shortcut string.
    pub shortcut: Option<String>,
    /// Whether this menu item is currently enabled.
    pub enabled: bool,
}

/// Host wrapper around [`UiState`] plus logical viewport dimensions and attachment state.
#[derive(Debug, Clone)]
pub struct HostUiState {
    ui: UiState,
    viewport_width: u32,
    viewport_height: u32,
    attached: bool,
}

impl Default for HostUiState {
    fn default() -> Self {
        Self::new(DEFAULT_UI_WIDTH, DEFAULT_UI_HEIGHT)
    }
}

impl HostUiState {
    /// Create a new [`HostUiState`] with the given logical viewport dimensions.
    #[must_use]
    pub fn new(viewport_width: u32, viewport_height: u32) -> Self {
        Self {
            ui: UiState::default(),
            viewport_width,
            viewport_height,
            attached: false,
        }
    }

    /// Update the measured logical viewport dimensions and window attachment flag.
    pub const fn set_measured_viewport(&mut self, width: u32, height: u32, attached: bool) {
        self.viewport_width = width;
        self.viewport_height = height;
        self.attached = attached;
    }

    /// Return `true` when a native viewer surface is currently attached.
    #[must_use]
    pub const fn is_attached(&self) -> bool {
        self.attached
    }

    /// Return the current measured logical viewport `(width, height)`.
    #[must_use]
    pub const fn viewport(&self) -> (u32, u32) {
        (self.viewport_width, self.viewport_height)
    }

    /// Current monotonic UI state revision.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.ui.revision
    }

    /// Build a [`LayoutInput`] from live [`TabSnapshot`] records and the authoritative active tab.
    #[must_use]
    pub fn layout_input_with_tabs(
        &self,
        live_tabs: &[TabSnapshot],
        active_tab_id: Option<u64>,
    ) -> LayoutInput {
        let tabs: Vec<TabLayoutItem> = live_tabs
            .iter()
            .map(|snap| TabLayoutItem {
                tab_id: snap.tab_id,
                title: snap.url.clone(),
                url: snap.url.clone(),
                active: active_tab_id == Some(snap.tab_id),
                agent_active: snap.control_owner == ControlOwner::Agent,
            })
            .collect();
        let active_url = active_tab_id
            .and_then(|id| live_tabs.iter().find(|s| s.tab_id == id))
            .map(|s| s.url.clone());
        let omnibox_text = if self.ui.omnibox_focused && !self.ui.omnibox_text.is_empty() {
            self.ui.omnibox_text.clone()
        } else {
            active_url.unwrap_or_else(|| self.ui.omnibox_text.clone())
        };
        LayoutInput {
            window_id: 1,
            sidebar_mode: self.ui.sidebar_mode,
            tabs,
            split_panes: None,
            show_home_button: true,
            omnibox_text,
            omnibox_focused: self.ui.omnibox_focused,
            active_profile_name: self.ui.active_profile_id.clone(),
            profile_switcher_open: self.ui.profile_switcher_open,
            profile_rows: vec![ProfileRowInput {
                id: self.ui.active_profile_id.clone(),
                name: self.ui.active_profile_id.clone(),
            }],
            profile_scroll_offset: 0,
            devtools_open: self.ui.devtools_open,
            devtools_active_tab: self.ui.devtools_active_tab,
            theme_dark: self.ui.theme_dark,
            revision: self.ui.revision,
        }
    }

    /// Build the current [`ControlRegistry`] covering all visible chrome controls for `live_tabs`.
    #[must_use]
    pub fn controls_with_tabs(
        &self,
        live_tabs: &[TabSnapshot],
        active_tab_id: Option<u64>,
    ) -> ControlRegistry {
        let input = self.layout_input_with_tabs(live_tabs, active_tab_id);
        let layout = compute_chrome_layout(&input, self.viewport_width, self.viewport_height);
        build_chrome_control_tree(&layout, &input)
    }

    /// Serialize the full `state://browser/ui` snapshot JSON payload from live tab state.
    #[must_use]
    pub fn snapshot_with_tabs(
        &self,
        live_tabs: &[TabSnapshot],
        active_tab_id: Option<u64>,
        can_go_back: bool,
        can_go_forward: bool,
    ) -> Value {
        let input = self.layout_input_with_tabs(live_tabs, active_tab_id);
        let (w, h) = self.viewport();
        let layout = compute_chrome_layout(&input, w, h);
        let controls = build_chrome_control_tree(&layout, &input);
        json!({
            "revision": self.ui.revision,
            "attached": self.is_attached(),
            "viewport": {
                "width": w,
                "height": h,
            },
            "active_tab_id": active_tab_id,
            "can_go_back": can_go_back,
            "can_go_forward": can_go_forward,
            "state": &self.ui,
            "layout": layout,
            "controls": controls,
        })
    }

    /// Resolve a [`ControlNode`] back to a concrete [`UiCommand`] using live tab identifiers.
    #[must_use]
    pub fn command_for_control_with_tabs(
        &self,
        node: &ControlNode,
        value: Option<&str>,
        live_tabs: &[TabSnapshot],
        active_tab_id: Option<u64>,
    ) -> Option<UiCommand> {
        let cmd = node.command.as_deref()?;
        match cmd {
            "tabs.activate" => {
                let tab_id = live_tabs
                    .iter()
                    .map(|s| s.tab_id)
                    .find(|id| opaque_control_id(node.window_id, &format!("tab:{id}")) == node.id)
                    .or(active_tab_id)?;
                Some(UiCommand::TabsActivate { tab_id })
            }
            "pane.focus" => {
                let tab_id = live_tabs
                    .iter()
                    .map(|s| s.tab_id)
                    .find(|id| {
                        opaque_control_id(node.window_id, &format!("content_pane:{id}")) == node.id
                    })
                    .or(active_tab_id)?;
                Some(UiCommand::PaneFocus { tab_id })
            }
            _ => self.command_for_control(node, value),
        }
    }

    /// Return the configured home URL for navigation commands.
    #[must_use]
    pub fn home_url(&self) -> &str {
        &self.ui.home_url
    }

    /// Update the live dark-theme preference in `UiState`.
    pub(crate) fn set_theme_dark(&mut self, dark: bool) {
        self.ui.theme_dark = dark;
    }

    /// Update the live home URL in `UiState`.
    pub(crate) fn set_home_url(&mut self, url: String) {
        self.ui.home_url = url;
    }

    /// Dispatch a [`UiCommand`] through [`CommandDispatcher`] for `actor`.
    ///
    /// # Errors
    /// Propagates any [`UiError`] returned by [`CommandDispatcher::dispatch`].
    pub fn dispatch_command(
        &mut self,
        command: &UiCommand,
        actor: ActorOrigin,
    ) -> Result<CommandOutcome, UiError> {
        let ui = std::mem::take(&mut self.ui);
        let mut dispatcher = CommandDispatcher::new(ui);
        let result = dispatcher.dispatch(command.clone(), actor);
        self.ui = dispatcher.handler().clone();
        result
    }

    /// Return the canonical browser menu entries backed by [`UiCommand`].
    #[must_use]
    pub fn menu_entries(&self) -> Vec<MenuEntry> {
        vec![
            MenuEntry {
                id: "file.new_tab".to_owned(),
                menu: "File".to_owned(),
                label: "New Tab".to_owned(),
                command: UiCommand::TabsCreate.canonical_name().to_owned(),
                shortcut: Some("Ctrl+T".to_owned()),
                enabled: true,
            },
            MenuEntry {
                id: "view.toggle_theme".to_owned(),
                menu: "View".to_owned(),
                label: "Toggle Theme".to_owned(),
                command: UiCommand::UiThemeToggle.canonical_name().to_owned(),
                shortcut: Some("Ctrl+Shift+D".to_owned()),
                enabled: true,
            },
            MenuEntry {
                id: "view.toggle_sidebar".to_owned(),
                menu: "View".to_owned(),
                label: "Toggle Sidebar".to_owned(),
                command: UiCommand::UiSidebarToggleMode.canonical_name().to_owned(),
                shortcut: Some("Ctrl+Shift+B".to_owned()),
                enabled: true,
            },
            MenuEntry {
                id: "view.toggle_devtools".to_owned(),
                menu: "View".to_owned(),
                label: "Toggle DevTools".to_owned(),
                command: UiCommand::DevToolsFocus.canonical_name().to_owned(),
                shortcut: Some("Ctrl+Shift+I".to_owned()),
                enabled: true,
            },
            MenuEntry {
                id: "profile.toggle_switcher".to_owned(),
                menu: "Profile".to_owned(),
                label: "Toggle Switcher".to_owned(),
                command: UiCommand::UiProfileSwitcherToggle
                    .canonical_name()
                    .to_owned(),
                shortcut: None,
                enabled: true,
            },
            MenuEntry {
                id: "control.human_takeover".to_owned(),
                menu: "Control".to_owned(),
                label: "Human Takeover".to_owned(),
                command: UiCommand::ControlTakeoverHuman.canonical_name().to_owned(),
                shortcut: None,
                enabled: self.ui.agent_active,
            },
        ]
    }

    /// Resolve a canonical menu entry identifier to its [`UiCommand`].
    #[must_use]
    pub fn command_for_menu_id(menu_id: &str) -> Option<UiCommand> {
        match menu_id {
            "file.new_tab" => Some(UiCommand::TabsCreate),
            "view.toggle_theme" => Some(UiCommand::UiThemeToggle),
            "view.toggle_sidebar" => Some(UiCommand::UiSidebarToggleMode),
            "view.toggle_devtools" => Some(UiCommand::DevToolsFocus),
            "profile.toggle_switcher" => Some(UiCommand::UiProfileSwitcherToggle),
            "control.human_takeover" => Some(UiCommand::ControlTakeoverHuman),
            _ => None,
        }
    }

    /// Resolve a normalized keyboard shortcut string to its canonical [`UiCommand`].
    #[must_use]
    pub fn command_for_shortcut(shortcut: &str) -> Option<UiCommand> {
        let normalized = shortcut.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "ctrl+t" => Some(UiCommand::TabsCreate),
            "ctrl+shift+i" | "f12" => Some(UiCommand::DevToolsFocus),
            "ctrl+l" => Some(UiCommand::OmniboxFocus),
            "ctrl+shift+b" => Some(UiCommand::UiSidebarToggleMode),
            "alt+home" => Some(UiCommand::TabsNavigateHome),
            "ctrl+shift+d" => Some(UiCommand::UiThemeToggle),
            "ctrl+," => Some(UiCommand::AppOpenInternal {
                page: "settings".to_owned(),
            }),
            _ => None,
        }
    }

    /// Resolve a [`ControlNode`] back to a concrete [`UiCommand`].
    #[must_use]
    pub fn command_for_control(
        &self,
        node: &ControlNode,
        value: Option<&str>,
    ) -> Option<UiCommand> {
        let cmd = node.command.as_deref()?;
        match cmd {
            "tabs.create" => Some(UiCommand::TabsCreate),
            "tabs.navigate_home" => Some(UiCommand::TabsNavigateHome),
            "tabs.activate" => {
                let tab_id = self
                    .ui
                    .tabs
                    .iter()
                    .copied()
                    .find(|id| opaque_control_id(node.window_id, &format!("tab:{id}")) == node.id)
                    .or(self.ui.active_tab_id)?;
                Some(UiCommand::TabsActivate { tab_id })
            }
            "omnibox.focus" => match value {
                Some(text) => Some(UiCommand::OmniboxSubmit {
                    text: text.to_owned(),
                }),
                None => Some(UiCommand::OmniboxFocus),
            },
            "omnibox.submit" => Some(UiCommand::OmniboxSubmit {
                text: value.unwrap_or(&self.ui.omnibox_text).to_owned(),
            }),
            "ui.theme.toggle" => Some(UiCommand::UiThemeToggle),
            "app.open_internal" => Some(UiCommand::AppOpenInternal {
                page: value.unwrap_or("settings").to_owned(),
            }),
            "ui.sidebar.toggle_mode" => Some(UiCommand::UiSidebarToggleMode),
            "ui.profile_switcher.toggle" => Some(UiCommand::UiProfileSwitcherToggle),
            "profiles.switch" => Some(UiCommand::ProfilesSwitch {
                profile_id: value.unwrap_or(&self.ui.active_profile_id).to_owned(),
            }),
            "control.takeover_human" => Some(UiCommand::ControlTakeoverHuman),
            "devtools.select_tab" => {
                let tab = parse_devtools_tab_label(&node.name).unwrap_or(DevToolsTab::Dom);
                Some(UiCommand::DevToolsSelectTab { tab })
            }
            "devtools.focus" => Some(UiCommand::DevToolsFocus),
            "pane.focus" => {
                let tab_id = self
                    .ui
                    .tabs
                    .iter()
                    .copied()
                    .find(|id| {
                        opaque_control_id(node.window_id, &format!("content_pane:{id}")) == node.id
                    })
                    .or(self.ui.active_tab_id)?;
                Some(UiCommand::PaneFocus { tab_id })
            }
            _ => None,
        }
    }
}

fn parse_devtools_tab_label(label: &str) -> Option<DevToolsTab> {
    DevToolsTab::ALL
        .into_iter()
        .find(|tab| tab.label().eq_ignore_ascii_case(label))
}
