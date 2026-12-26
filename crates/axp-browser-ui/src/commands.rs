//! Unified UI commands and origin-neutral command dispatcher.

use serde::{Deserialize, Serialize};

use crate::error::UiError;
use crate::layout::{DevToolsTab, SidebarMode};

/// Actor that originated a [`UiCommand`].
///
/// [`CommandDispatcher`] enforces identical execution semantics regardless of origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorOrigin {
    /// Human user operating keyboard, pointer, or assistive technology.
    Human,
    /// Automated agent operating semantic or graphical control interfaces.
    Agent,
}

/// Result record emitted after dispatching a [`UiCommand`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutcome {
    /// Canonical command name executed.
    pub command: String,
    /// Originator that submitted the command.
    pub actor: ActorOrigin,
    /// Whether the command mutated state and advanced the revision.
    pub applied: bool,
    /// UI state revision before dispatch.
    pub prev_revision: u64,
    /// UI state revision after dispatch.
    pub new_revision: u64,
    /// Optional undo token for reversible mutations.
    pub undo_token: Option<String>,
    /// Canonical `state://` URIs invalidated by the mutation.
    pub changed_uris: Vec<String>,
}

/// Canonical window-independent UI commands shared by human and agent entry paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiCommand {
    /// Activate the tab with the given identifier.
    TabsActivate {
        /// Identifier of the tab to activate.
        tab_id: u64,
    },
    /// Create a new tab and make it active.
    TabsCreate,
    /// Close the tab with the given identifier.
    TabsClose {
        /// Identifier of the tab to close.
        tab_id: u64,
    },
    /// Navigate the active tab back in history.
    NavBack,
    /// Navigate the active tab forward in history.
    NavForward,
    /// Reload the active tab.
    NavReload,
    /// Navigate the active tab to the configured home page.
    TabsNavigateHome,
    /// Move keyboard focus to the omnibox.
    OmniboxFocus,
    /// Submit navigation text or search query from the omnibox.
    OmniboxSubmit {
        /// URL or search query entered into the omnibox.
        text: String,
    },
    /// Toggle between light and dark themes.
    UiThemeToggle,
    /// Open an internal browser page (e.g., `"settings"`).
    AppOpenInternal {
        /// Internal page slug.
        page: String,
    },
    /// Cycle the sidebar / tab-strip layout mode.
    UiSidebarToggleMode,
    /// Toggle the profile switcher popover.
    UiProfileSwitcherToggle,
    /// Switch the active browser profile.
    ProfilesSwitch {
        /// Target profile identifier.
        profile_id: String,
    },
    /// Request human takeover from an active agent session.
    ControlTakeoverHuman,
    /// Select a tab inside the DevTools dock (opening DevTools if closed).
    DevToolsSelectTab {
        /// DevTools tab to select.
        tab: DevToolsTab,
    },
    /// Focus the DevTools dock body.
    DevToolsFocus,
    /// Focus the web content pane for the given tab.
    PaneFocus {
        /// Identifier of the pane's tab.
        tab_id: u64,
    },
    /// Zoom the active tab in by one step.
    UiZoomIn,
    /// Zoom the active tab out by one step.
    UiZoomOut,
    /// Reset the active tab zoom to 100%.
    UiZoomReset,
    /// Open or focus the find-in-page bar.
    UiFindInPage,
    /// Toggle split-pane mode in the active window.
    UiSplitPaneToggle,
    /// Toggle bookmark state for the active tab.
    UiBookmarkToggle,
    /// Toggle the browser overflow/app menu popover.
    UiMenuToggle,
    /// Toggle the site identity / security popover.
    UiSiteIdentityToggle,
    /// Toggle the workspace / space switcher popover.
    UiSpaceSwitcherToggle,
    /// Open a new browser window (standard or private).
    WindowCreate {
        /// Whether the new window uses an ephemeral private session.
        private: bool,
    },
}

impl UiCommand {
    /// Canonical dot-delimited command identifier.
    #[must_use]
    pub const fn canonical_name(&self) -> &'static str {
        match self {
            Self::TabsActivate { .. } => "tabs.activate",
            Self::TabsCreate => "tabs.create",
            Self::TabsClose { .. } => "tabs.close",
            Self::NavBack => "nav.back",
            Self::NavForward => "nav.forward",
            Self::NavReload => "nav.reload",
            Self::TabsNavigateHome => "tabs.navigate_home",
            Self::OmniboxFocus => "omnibox.focus",
            Self::OmniboxSubmit { .. } => "omnibox.submit",
            Self::UiThemeToggle => "ui.theme.toggle",
            Self::AppOpenInternal { .. } => "app.open_internal",
            Self::UiSidebarToggleMode => "ui.sidebar.toggle_mode",
            Self::UiProfileSwitcherToggle => "ui.profile_switcher.toggle",
            Self::ProfilesSwitch { .. } => "profiles.switch",
            Self::ControlTakeoverHuman => "control.takeover_human",
            Self::DevToolsSelectTab { .. } => "devtools.select_tab",
            Self::DevToolsFocus => "devtools.focus",
            Self::PaneFocus { .. } => "pane.focus",
            Self::UiZoomIn => "ui.zoom.in",
            Self::UiZoomOut => "ui.zoom.out",
            Self::UiZoomReset => "ui.zoom.reset",
            Self::UiFindInPage => "ui.find_in_page",
            Self::UiSplitPaneToggle => "ui.split_pane.toggle",
            Self::UiBookmarkToggle => "bookmarks.toggle",
            Self::UiMenuToggle => "ui.menu.toggle",
            Self::UiSiteIdentityToggle => "ui.site_identity.toggle",
            Self::UiSpaceSwitcherToggle => "ui.space_switcher.toggle",
            Self::WindowCreate { private: false } => "window.create",
            Self::WindowCreate { private: true } => "window.create_private",
        }
    }
}

/// Target state receiver for [`CommandDispatcher`].
pub trait UiCommandHandler {
    /// Current monotonic state revision.
    fn revision(&self) -> u64;

    /// Apply `command` uniformly regardless of `actor`, returning invalidated state URIs.
    ///
    /// # Errors
    /// Returns [`UiError`] if the command is invalid for the current state.
    fn apply_command(
        &mut self,
        command: &UiCommand,
        actor: ActorOrigin,
    ) -> Result<Vec<String>, UiError>;
}

/// Minimum page zoom in milli-scale units (25%).
pub const MIN_UI_ZOOM_MILLI: u32 = 250;
/// Default page zoom in milli-scale units (100%).
pub const DEFAULT_UI_ZOOM_MILLI: u32 = 1000;
/// Maximum page zoom in milli-scale units (500%).
pub const MAX_UI_ZOOM_MILLI: u32 = 5000;
/// Single-step zoom increment in milli-scale units (10%).
pub const UI_ZOOM_STEP_MILLI: u32 = 100;

const fn default_zoom_milli() -> u32 {
    DEFAULT_UI_ZOOM_MILLI
}

/// Deterministic window-independent UI state suitable for headless and differential testing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiState {
    /// Monotonic UI revision counter.
    pub revision: u64,
    /// Active sidebar / tab strip mode.
    pub sidebar_mode: SidebarMode,
    /// Whether dark theme is enabled.
    pub theme_dark: bool,
    /// Whether the omnibox has keyboard focus.
    pub omnibox_focused: bool,
    /// Current omnibox text.
    pub omnibox_text: String,
    /// Currently active tab identifier, if any.
    pub active_tab_id: Option<u64>,
    /// Ordered tab identifiers in the active workspace.
    pub tabs: Vec<u64>,
    /// Next tab identifier allocated by [`UiCommand::TabsCreate`].
    pub next_tab_id: u64,
    /// Active profile identifier.
    pub active_profile_id: String,
    /// Whether the profile switcher popover is open.
    pub profile_switcher_open: bool,
    /// Whether an agent currently holds control of the active tab.
    pub agent_active: bool,
    /// Whether the DevTools dock is open.
    pub devtools_open: bool,
    /// Selected DevTools tab.
    pub devtools_active_tab: DevToolsTab,
    /// Tab identifier of the focused web content pane, if any.
    pub focused_pane_tab_id: Option<u64>,
    /// Most recently opened internal page slug, if any.
    pub last_internal_page: Option<String>,
    /// Configured home URL.
    pub home_url: String,
    /// Active page zoom level in milli-scale units (`1000` = 100%).
    #[serde(default = "default_zoom_milli")]
    pub zoom_milli: u32,
    /// Whether the find-in-page bar is open.
    #[serde(default)]
    pub find_in_page_open: bool,
    /// Whether split-pane mode is enabled.
    #[serde(default)]
    pub split_pane_open: bool,
    /// Whether the browser overflow menu popover is open.
    #[serde(default)]
    pub menu_open: bool,
    /// Whether the site identity / security popover is open.
    #[serde(default)]
    pub site_identity_open: bool,
    /// Whether the workspace / space switcher popover is open.
    #[serde(default)]
    pub space_switcher_open: bool,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            revision: 0,
            sidebar_mode: SidebarMode::VerticalExpanded,
            theme_dark: false,
            omnibox_focused: false,
            omnibox_text: String::new(),
            active_tab_id: Some(1),
            tabs: vec![1],
            next_tab_id: 2,
            active_profile_id: "default".to_owned(),
            profile_switcher_open: false,
            agent_active: false,
            devtools_open: false,
            devtools_active_tab: DevToolsTab::Dom,
            focused_pane_tab_id: Some(1),
            last_internal_page: None,
            home_url: "about:blank".to_owned(),
            zoom_milli: DEFAULT_UI_ZOOM_MILLI,
            find_in_page_open: false,
            split_pane_open: false,
            menu_open: false,
            site_identity_open: false,
            space_switcher_open: false,
        }
    }
}

impl UiCommandHandler for UiState {
    fn revision(&self) -> u64 {
        self.revision
    }

    fn apply_command(
        &mut self,
        command: &UiCommand,
        _actor: ActorOrigin,
    ) -> Result<Vec<String>, UiError> {
        let changed = match command {
            UiCommand::TabsActivate { tab_id } => self.activate_tab(*tab_id)?,
            UiCommand::TabsCreate => self.create_tab(),
            UiCommand::TabsClose { tab_id } => self.close_tab(*tab_id)?,
            UiCommand::NavBack | UiCommand::NavForward => {
                vec![
                    "state://browser/tabs".to_owned(),
                    "state://browser/omnibox".to_owned(),
                ]
            }
            UiCommand::NavReload => vec!["state://browser/tabs".to_owned()],
            UiCommand::TabsNavigateHome => {
                self.omnibox_text = self.home_url.clone();
                self.omnibox_focused = false;
                vec![
                    "state://browser/tabs".to_owned(),
                    "state://browser/omnibox".to_owned(),
                ]
            }
            UiCommand::OmniboxFocus => {
                self.omnibox_focused = true;
                vec!["state://browser/omnibox".to_owned()]
            }
            UiCommand::OmniboxSubmit { text } => {
                self.omnibox_text = text.clone();
                self.omnibox_focused = false;
                vec![
                    "state://browser/omnibox".to_owned(),
                    "state://browser/tabs".to_owned(),
                ]
            }
            UiCommand::UiThemeToggle => {
                self.theme_dark = !self.theme_dark;
                vec!["state://browser/ui".to_owned()]
            }
            UiCommand::AppOpenInternal { page } => {
                self.last_internal_page = Some(page.clone());
                vec!["state://browser/app".to_owned()]
            }
            UiCommand::UiSidebarToggleMode => {
                self.sidebar_mode = match self.sidebar_mode {
                    SidebarMode::VerticalExpanded => SidebarMode::VerticalCompact,
                    SidebarMode::VerticalCompact => SidebarMode::TopTabStrip,
                    SidebarMode::TopTabStrip => SidebarMode::AutoHide,
                    SidebarMode::AutoHide => SidebarMode::VerticalExpanded,
                };
                vec!["state://browser/ui".to_owned()]
            }
            UiCommand::UiProfileSwitcherToggle => {
                self.profile_switcher_open = !self.profile_switcher_open;
                vec!["state://browser/profiles".to_owned()]
            }
            UiCommand::ProfilesSwitch { profile_id } => {
                self.active_profile_id = profile_id.clone();
                self.profile_switcher_open = false;
                vec!["state://browser/profiles".to_owned()]
            }
            UiCommand::ControlTakeoverHuman => {
                self.agent_active = false;
                vec!["state://browser/session".to_owned()]
            }
            UiCommand::DevToolsSelectTab { tab } => {
                self.devtools_open = true;
                self.devtools_active_tab = *tab;
                vec!["state://browser/devtools".to_owned()]
            }
            UiCommand::DevToolsFocus => {
                self.devtools_open = true;
                self.omnibox_focused = false;
                vec!["state://browser/devtools".to_owned()]
            }
            UiCommand::PaneFocus { tab_id } => {
                self.focused_pane_tab_id = Some(*tab_id);
                self.omnibox_focused = false;
                vec!["state://browser/session".to_owned()]
            }
            UiCommand::UiZoomIn
            | UiCommand::UiZoomOut
            | UiCommand::UiZoomReset
            | UiCommand::UiFindInPage
            | UiCommand::UiSplitPaneToggle
            | UiCommand::UiMenuToggle
            | UiCommand::UiSiteIdentityToggle
            | UiCommand::UiSpaceSwitcherToggle => self.apply_chrome_view_command(command),
            UiCommand::UiBookmarkToggle | UiCommand::WindowCreate { .. } => Vec::new(),
        };
        if !changed.is_empty() {
            self.revision = self.revision.saturating_add(1);
        }
        Ok(changed)
    }
}

impl UiState {
    fn apply_chrome_view_command(&mut self, command: &UiCommand) -> Vec<String> {
        match command {
            UiCommand::UiZoomIn => {
                let next = self
                    .zoom_milli
                    .saturating_add(UI_ZOOM_STEP_MILLI)
                    .min(MAX_UI_ZOOM_MILLI);
                if next == self.zoom_milli {
                    return Vec::new();
                }
                self.zoom_milli = next;
                vec!["state://browser/ui".to_owned()]
            }
            UiCommand::UiZoomOut => {
                let next = self
                    .zoom_milli
                    .saturating_sub(UI_ZOOM_STEP_MILLI)
                    .max(MIN_UI_ZOOM_MILLI);
                if next == self.zoom_milli {
                    return Vec::new();
                }
                self.zoom_milli = next;
                vec!["state://browser/ui".to_owned()]
            }
            UiCommand::UiZoomReset => {
                if self.zoom_milli == DEFAULT_UI_ZOOM_MILLI {
                    return Vec::new();
                }
                self.zoom_milli = DEFAULT_UI_ZOOM_MILLI;
                vec!["state://browser/ui".to_owned()]
            }
            UiCommand::UiFindInPage => {
                self.find_in_page_open = !self.find_in_page_open;
                vec!["state://browser/ui".to_owned()]
            }
            UiCommand::UiSplitPaneToggle => {
                self.split_pane_open = !self.split_pane_open;
                vec!["state://browser/ui".to_owned()]
            }
            UiCommand::UiMenuToggle => {
                self.menu_open = !self.menu_open;
                vec!["state://browser/ui".to_owned()]
            }
            UiCommand::UiSiteIdentityToggle => {
                self.site_identity_open = !self.site_identity_open;
                vec!["state://browser/ui".to_owned()]
            }
            UiCommand::UiSpaceSwitcherToggle => {
                self.space_switcher_open = !self.space_switcher_open;
                vec!["state://browser/workspaces".to_owned()]
            }
            _ => Vec::new(),
        }
    }
    fn activate_tab(&mut self, tab_id: u64) -> Result<Vec<String>, UiError> {
        if !self.tabs.contains(&tab_id) {
            return Err(UiError::CommandRejected {
                command: "tabs.activate".to_owned(),
                reason: format!("unknown tab_id {tab_id}"),
            });
        }
        self.active_tab_id = Some(tab_id);
        self.focused_pane_tab_id = Some(tab_id);
        Ok(vec!["state://browser/tabs".to_owned()])
    }

    fn create_tab(&mut self) -> Vec<String> {
        let id = self.next_tab_id;
        self.next_tab_id = self.next_tab_id.saturating_add(1);
        self.tabs.push(id);
        self.active_tab_id = Some(id);
        self.focused_pane_tab_id = Some(id);
        vec!["state://browser/tabs".to_owned()]
    }

    fn close_tab(&mut self, tab_id: u64) -> Result<Vec<String>, UiError> {
        let Some(pos) = self.tabs.iter().position(|id| *id == tab_id) else {
            return Err(UiError::CommandRejected {
                command: "tabs.close".to_owned(),
                reason: format!("unknown tab_id {tab_id}"),
            });
        };
        self.tabs.remove(pos);
        if self.active_tab_id == Some(tab_id) {
            self.active_tab_id = self.tabs.first().copied();
        }
        if self.focused_pane_tab_id == Some(tab_id) {
            self.focused_pane_tab_id = self.active_tab_id;
        }
        Ok(vec!["state://browser/tabs".to_owned()])
    }
}

/// Dispatcher executing [`UiCommand`]s through a single code path for both human and agent origins.
#[derive(Debug, Clone)]
pub struct CommandDispatcher<H = UiState> {
    handler: H,
}

impl<H: UiCommandHandler> CommandDispatcher<H> {
    /// Wrap a [`UiCommandHandler`] inside a new [`CommandDispatcher`].
    #[must_use]
    pub const fn new(handler: H) -> Self {
        Self { handler }
    }

    /// Borrow the underlying handler state.
    #[must_use]
    pub const fn handler(&self) -> &H {
        &self.handler
    }

    /// Mutably borrow the underlying handler state.
    pub const fn handler_mut(&mut self) -> &mut H {
        &mut self.handler
    }

    /// Execute `command` on behalf of `actor`, returning a [`CommandOutcome`].
    ///
    /// # Errors
    /// Propagates any [`UiError`] returned by the handler.
    pub fn dispatch(
        &mut self,
        command: UiCommand,
        actor: ActorOrigin,
    ) -> Result<CommandOutcome, UiError> {
        let prev_revision = self.handler.revision();
        let command_name = command.canonical_name().to_owned();
        let changed_uris = self.handler.apply_command(&command, actor)?;
        let new_revision = self.handler.revision();
        Ok(CommandOutcome {
            command: command_name,
            actor,
            applied: new_revision > prev_revision || !changed_uris.is_empty(),
            prev_revision,
            new_revision,
            undo_token: None,
            changed_uris,
        })
    }
}

impl CommandDispatcher<UiState> {
    /// Borrow the underlying [`UiState`].
    #[must_use]
    pub const fn state(&self) -> &UiState {
        &self.handler
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command_sequence() -> Vec<UiCommand> {
        vec![
            UiCommand::TabsCreate,
            UiCommand::TabsActivate { tab_id: 2 },
            UiCommand::OmniboxFocus,
            UiCommand::OmniboxSubmit {
                text: "https://example.org".to_owned(),
            },
            UiCommand::UiThemeToggle,
            UiCommand::UiSidebarToggleMode,
            UiCommand::UiProfileSwitcherToggle,
            UiCommand::ProfilesSwitch {
                profile_id: "work".to_owned(),
            },
            UiCommand::ControlTakeoverHuman,
            UiCommand::DevToolsSelectTab {
                tab: DevToolsTab::Network,
            },
            UiCommand::DevToolsFocus,
            UiCommand::PaneFocus { tab_id: 2 },
            UiCommand::AppOpenInternal {
                page: "settings".to_owned(),
            },
            UiCommand::TabsNavigateHome,
            UiCommand::NavBack,
            UiCommand::NavForward,
            UiCommand::NavReload,
            UiCommand::UiZoomIn,
            UiCommand::UiZoomReset,
            UiCommand::UiZoomOut,
            UiCommand::UiFindInPage,
            UiCommand::UiSplitPaneToggle,
            UiCommand::UiBookmarkToggle,
            UiCommand::UiMenuToggle,
            UiCommand::UiSiteIdentityToggle,
            UiCommand::UiSpaceSwitcherToggle,
            UiCommand::WindowCreate { private: false },
            UiCommand::WindowCreate { private: true },
            UiCommand::TabsClose { tab_id: 2 },
        ]
    }

    #[test]
    fn dispatcher_parity_human_and_agent() {
        let initial = UiState {
            agent_active: true,
            ..UiState::default()
        };
        let mut human = CommandDispatcher::new(initial.clone());
        let mut agent = CommandDispatcher::new(initial);

        for cmd in command_sequence() {
            let expected_applied = !matches!(
                cmd,
                UiCommand::UiBookmarkToggle | UiCommand::WindowCreate { .. }
            );
            let h = human
                .dispatch(cmd.clone(), ActorOrigin::Human)
                .expect("human dispatch succeeds");
            let a = agent
                .dispatch(cmd, ActorOrigin::Agent)
                .expect("agent dispatch succeeds");

            assert_eq!(h.actor, ActorOrigin::Human);
            assert_eq!(a.actor, ActorOrigin::Agent);
            assert_eq!(h.command, a.command);
            assert_eq!(h.applied, a.applied);
            assert_eq!(h.applied, expected_applied);
            assert_eq!(h.prev_revision, a.prev_revision);
            assert_eq!(h.new_revision, a.new_revision);
            assert_eq!(h.changed_uris, a.changed_uris);
        }

        assert_eq!(human.state(), agent.state());
        assert_eq!(human.state().tabs, vec![1]);
        assert_eq!(human.state().zoom_milli, 900);
        assert!(human.state().find_in_page_open);
        assert!(human.state().split_pane_open);
        assert!(human.state().menu_open);
        assert!(human.state().site_identity_open);
        assert!(human.state().space_switcher_open);
    }

    #[test]
    fn unbacked_and_noop_zoom_reset_report_applied_false() {
        let mut dispatcher = CommandDispatcher::new(UiState::default());

        let reset_at_default = dispatcher
            .dispatch(UiCommand::UiZoomReset, ActorOrigin::Agent)
            .expect("zoom reset at 100%");
        assert!(!reset_at_default.applied);
        assert_eq!(
            reset_at_default.prev_revision,
            reset_at_default.new_revision
        );

        let bookmark = dispatcher
            .dispatch(UiCommand::UiBookmarkToggle, ActorOrigin::Agent)
            .expect("unbacked bookmark toggle");
        assert!(!bookmark.applied);
        assert_eq!(bookmark.prev_revision, bookmark.new_revision);
    }
}
