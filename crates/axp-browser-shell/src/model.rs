//! Desktop shell state model (`Profile -> Workspace -> Tab`), split layouts,
//! command palette, omnibox, find bar, glance modal, and DevTools state.

use std::collections::HashMap;
use std::path::PathBuf;

use axp_browser_proto::{
    BrokenSiteCategory, BrowserSettings, CrashReport, ExtensionEntry, SettingsCategory,
    ShellControlCommand, WELCOME_URL,
};

pub use crate::internal_pages::DesktopExtraSettings;
use crate::{
    ai_drawer::AiDrawerState,
    bookmarks::BookmarkEntry,
    context_menu::ContextMenuState,
    daily_data::{DownloadEntry, HistoryEntry, SavedLoginEntry},
    devtools::DevToolsState,
    error::ShellError,
    internal_pages::SyncSettingsUiState,
    palette::CommandPalette,
    route_nav::{RouteNavState, Scope},
    shell::layout::PixelRect,
    shell::permissions::{PermissionQueue, StoredPermissionRow},
    tokens::{ProfileSwitcherState, derive_initials, derive_tint_rgb},
};

/// Metadata for a browser profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileMeta {
    /// Stable profile identifier.
    pub id: String,
    /// User-facing profile name.
    pub display_name: String,
    /// Short 1-2 character badge initials.
    pub initials: String,
    /// Accent RGB color for workspace chrome cues.
    pub accent_rgb: [u8; 3],
    /// Soft background tint RGB color for the profile badge.
    pub tint_rgb: [u8; 3],
    /// Whether profile storage is ephemeral (cleared on exit).
    pub is_ephemeral: bool,
}

impl ProfileMeta {
    /// Construct a [`ProfileMeta`] with explicit identity badge initials and tint color.
    #[must_use]
    pub fn preset(
        id: &str,
        display_name: &str,
        initials: &str,
        accent_rgb: [u8; 3],
        tint_rgb: [u8; 3],
        is_ephemeral: bool,
    ) -> Self {
        Self {
            id: id.to_owned(),
            display_name: display_name.to_owned(),
            initials: initials.to_owned(),
            accent_rgb,
            tint_rgb,
            is_ephemeral,
        }
    }
}

/// Metadata for a single tab inside a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabItem {
    /// Stable tab identifier unique across the shell session.
    pub tab_id: u64,
    /// Current document title.
    pub title: String,
    /// Current URL string.
    pub url: String,
    /// Whether the tab is pinned to the top of the tab list.
    pub is_pinned: bool,
    /// Whether the active navigation uses verified TLS.
    pub tls_secure: bool,
    /// Whether an agent currently holds active control of this tab.
    pub agent_active: bool,
}

pub use axp_browser_ui::SidebarMode;

/// Shell color theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// Light theme palette.
    Light,
    /// Dark theme palette.
    Dark,
    /// Follow the operating system theme preference.
    #[default]
    System,
}

/// Orientation of a split-view divider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitAxis {
    /// First pane on the left, second pane on the right.
    Horizontal,
    /// First pane on top, second pane on the bottom.
    Vertical,
}

/// Axis-aligned floating-point rectangle representing a pane region.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaneRect {
    /// Left coordinate.
    pub x: f32,
    /// Top coordinate.
    pub y: f32,
    /// Width of the pane.
    pub width: f32,
    /// Height of the pane.
    pub height: f32,
}

impl PaneRect {
    /// Return `true` if `(x, y)` lies inside `[self.x, self.x + width) x [self.y, self.y + height)`.
    #[must_use]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

/// Recursive binary tree defining split-view tab panes.
#[derive(Debug, Clone, PartialEq)]
pub enum SplitNode {
    /// Leaf pane rendering a single tab.
    Leaf {
        /// Tab displayed inside this leaf.
        tab_id: u64,
    },
    /// Internal split node dividing bounds between two subtrees.
    Split {
        /// Split orientation.
        axis: SplitAxis,
        /// Fraction allocated to `first` (clamped to `0.1..=0.9`).
        ratio: f32,
        /// First child subtree.
        first: Box<SplitNode>,
        /// Second child subtree.
        second: Box<SplitNode>,
    },
}

impl SplitNode {
    /// Clamp a split ratio into the safe `0.1..=0.9` range.
    #[must_use]
    pub fn clamp_ratio(ratio: f32) -> f32 {
        if !ratio.is_finite() {
            return 0.5;
        }
        ratio.clamp(0.1, 0.9)
    }

    /// Compute the `(tab_id, PaneRect)` list for all leaves within `bounds`.
    #[must_use]
    pub fn layout_rects(&self, bounds: PaneRect) -> Vec<(u64, PaneRect)> {
        let mut out = Vec::new();
        self.collect_rects(bounds, &mut out);
        out
    }

    fn collect_rects(&self, bounds: PaneRect, out: &mut Vec<(u64, PaneRect)>) {
        match self {
            Self::Leaf { tab_id } => out.push((*tab_id, bounds)),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let r = Self::clamp_ratio(*ratio);
                let (rect_a, rect_b) = match axis {
                    SplitAxis::Horizontal => {
                        let w1 = bounds.width * r;
                        (
                            PaneRect {
                                x: bounds.x,
                                y: bounds.y,
                                width: w1,
                                height: bounds.height,
                            },
                            PaneRect {
                                x: bounds.x + w1,
                                y: bounds.y,
                                width: (bounds.width - w1).max(0.0),
                                height: bounds.height,
                            },
                        )
                    }
                    SplitAxis::Vertical => {
                        let h1 = bounds.height * r;
                        (
                            PaneRect {
                                x: bounds.x,
                                y: bounds.y,
                                width: bounds.width,
                                height: h1,
                            },
                            PaneRect {
                                x: bounds.x,
                                y: bounds.y + h1,
                                width: bounds.width,
                                height: (bounds.height - h1).max(0.0),
                            },
                        )
                    }
                };
                first.collect_rects(rect_a, out);
                second.collect_rects(rect_b, out);
            }
        }
    }

    /// Locate the leaf pane containing point `(x, y)` inside `bounds`.
    #[must_use]
    pub fn pane_at_point(&self, bounds: PaneRect, x: f32, y: f32) -> Option<(u64, PaneRect)> {
        self.layout_rects(bounds)
            .into_iter()
            .find(|(_, rect)| rect.contains(x, y))
    }

    /// Split the leaf matching `target_tab_id` into `target_tab_id` and `new_tab_id`.
    ///
    /// Returns `true` if `target_tab_id` was found and split.
    pub fn split_tab(
        &mut self,
        target_tab_id: u64,
        new_tab_id: u64,
        axis: SplitAxis,
        ratio: f32,
    ) -> bool {
        if target_tab_id == new_tab_id {
            return false;
        }
        match self {
            Self::Leaf { tab_id } if *tab_id == target_tab_id => {
                *self = Self::Split {
                    axis,
                    ratio: Self::clamp_ratio(ratio),
                    first: Box::new(Self::Leaf {
                        tab_id: target_tab_id,
                    }),
                    second: Box::new(Self::Leaf { tab_id: new_tab_id }),
                };
                true
            }
            Self::Leaf { .. } => false,
            Self::Split { first, second, .. } => {
                first.split_tab(target_tab_id, new_tab_id, axis, ratio)
                    || second.split_tab(target_tab_id, new_tab_id, axis, ratio)
            }
        }
    }

    /// Remove `target_tab_id` from the split tree, collapsing single-child splits.
    ///
    /// Returns `Some(updated_tree)` when at least one leaf remains, or `None` when empty.
    #[must_use]
    pub fn remove_tab(self, target_tab_id: u64) -> Option<Self> {
        match self {
            Self::Leaf { tab_id } => {
                if tab_id == target_tab_id {
                    None
                } else {
                    Some(self)
                }
            }
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let first_opt = first.remove_tab(target_tab_id);
                let second_opt = second.remove_tab(target_tab_id);
                match (first_opt, second_opt) {
                    (Some(f), Some(s)) => Some(Self::Split {
                        axis,
                        ratio: Self::clamp_ratio(ratio),
                        first: Box::new(f),
                        second: Box::new(s),
                    }),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }
}

/// Workspace grouping tabs and an optional split layout within a profile.
#[derive(Debug, Clone, PartialEq)]
pub struct Workspace {
    /// Stable workspace identifier unique within its profile.
    pub id: String,
    /// User-facing workspace name.
    pub name: String,
    /// Ordered tabs belonging to this workspace.
    pub tabs: Vec<TabItem>,
    /// Currently focused tab identifier.
    pub active_tab_id: Option<u64>,
    /// Optional split-view layout tree.
    pub split_layout: Option<SplitNode>,
}

/// Ephemeral preview modal ("Glance") for inspecting a link without leaving the active tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlanceModal {
    /// URL opened inside the glance overlay.
    pub url: String,
    /// Title shown in the glance header.
    pub title: String,
}

/// Omnibox input and focus state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OmniboxState {
    /// Current text inside the address bar.
    pub text: String,
    /// Whether the omnibox currently holds keyboard focus.
    pub focused: bool,
    /// Caret, selection, undo/redo, and IME preedit buffer backing omnibox editing.
    pub input: crate::text_input::TextInputState,
}

/// Centered search input state for `browsr://home`, independent of the top omnibox.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HomeSearchState {
    /// Editable UTF-8 text buffer with caret, selection, IME preedit, and undo/redo.
    pub input: crate::text_input::TextInputState,
    /// Whether the centered `browsr://home` search box currently holds keyboard focus.
    pub focused: bool,
}

/// In-page find bar state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FindBarState {
    /// Whether the find bar is visible.
    pub open: bool,
    /// Active search query.
    pub query: String,
    /// Active 0-based match index.
    pub active_match: usize,
    /// Total number of matches reported by the renderer.
    pub match_count: usize,
    /// Bounding highlight rectangles in content-relative pixel coordinates.
    pub highlights: Vec<PixelRect>,
}

/// Profile container holding metadata and workspaces.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileContainer {
    /// Profile display metadata.
    pub meta: ProfileMeta,
    /// Workspaces belonging to this profile.
    pub workspaces: Vec<Workspace>,
    /// Currently active workspace identifier.
    pub active_workspace_id: String,
}

/// Root desktop shell state (`Profile -> Workspace -> Tab`).
#[derive(Debug, Clone, PartialEq)]
pub struct ShellState {
    /// Registered profiles.
    pub profiles: Vec<ProfileContainer>,
    /// Active profile identifier.
    pub active_profile_id: String,
    /// Sidebar layout mode.
    pub sidebar_mode: SidebarMode,
    /// Color theme preference.
    pub theme_mode: ThemeMode,
    /// Address bar state.
    pub omnibox: OmniboxState,
    /// Centered `browsr://home` search box state.
    pub home_search: HomeSearchState,
    /// Find bar state.
    pub find_bar: FindBarState,
    /// Developer tools drawer state.
    pub devtools: DevToolsState,
    /// Command palette state.
    pub command_palette: CommandPalette,
    /// Optional Glance preview modal.
    pub glance: Option<GlanceModal>,
    /// Top-bar profile switcher popover state.
    pub profile_switcher: ProfileSwitcherState,
    /// Persisted browser preferences.
    pub settings: BrowserSettings,
    /// Extended desktop-shell preferences synchronized from `state://browser/settings`.
    pub extra_settings: DesktopExtraSettings,
    /// Optional data directory for persisting `settings.json`.
    pub data_dir: Option<PathBuf>,
    /// Selected category on `browsr://settings`.
    pub active_settings_category: SettingsCategory,
    /// Draft text in the custom Adblock rule editor on `browsr://settings`.
    pub custom_rule_input: String,
    /// Whether the custom Adblock rule editor currently holds keyboard focus.
    pub custom_rule_editor_focused: bool,
    /// Per-tab scroll offsets (`(scroll_x, scroll_y)`) persisted in the session journal.
    pub scroll_offsets: HashMap<u64, (f32, f32)>,
    /// Authoritative per-tab zoom levels in milli-scale (`1000` = 100%) synced from host UI state.
    pub tab_zoom_milli: HashMap<u64, i32>,
    /// Saved bookmarks shown on `browsr://bookmarks`.
    pub bookmarks: Vec<BookmarkEntry>,
    /// Local browsing history shown on `browsr://history`.
    pub history: Vec<HistoryEntry>,
    /// Download entries shown on `browsr://downloads`.
    pub downloads: Vec<DownloadEntry>,
    /// Saved login metadata shown on `browsr://passwords`.
    pub saved_logins: Vec<SavedLoginEntry>,
    /// Installed extensions shown on `browsr://extensions`.
    pub extensions: Vec<ExtensionEntry>,
    /// Opt-in AI assistant drawer state (`Ctrl+Shift+A`).
    pub ai_drawer: AiDrawerState,
    /// Encrypted sync UI state for `browsr://settings#sync`.
    pub sync_ui: SyncSettingsUiState,
    /// Right-click context menu overlay state.
    pub context_menu: ContextMenuState,
    /// Active popover menu and nested submenu stack.
    pub popovers: crate::popovers::PopoverStack,
    /// Active modal dialog overlay state.
    pub modal_dialog: crate::dialogs::ModalDialogState,
    /// Floating toast notification FIFO queue.
    pub toasts: crate::exceptions::ToastQueue,
    /// Eight-step first-launch onboarding selections state.
    pub onboarding: crate::internal_pages::OnboardingState,
    /// Agent session lifecycle, scoped capability grants, and action receipts.
    pub agent_sessions: crate::agent_sessions::AgentSessionController,
    /// Bounded developer tools network, console, and HAR export workspace.
    pub devtools_workspace: crate::devtools_suite::DevToolsWorkspace,
    /// Pending human permission prompt queue across tabs.
    pub permissions: PermissionQueue,
    /// Most recent blocked autoplay notification `(tab_id, top_site, origin)`.
    pub autoplay_blocked: Option<(u64, String, String)>,
    /// Persisted site permission rows rendered on `browsr://settings`.
    pub stored_permissions: Vec<StoredPermissionRow>,
    /// Crash report summaries recorded from host crash events.
    pub crash_reports: Vec<CrashReport>,
    /// Selected issue category on `browsr://report`.
    pub report_site_category: BrokenSiteCategory,
    /// Pre-filled sanitized URL preview on `browsr://report`.
    pub report_site_url: Option<String>,
    /// Available update notification `(version, channel)` received from host.
    pub update_ready: Option<(String, String)>,
    /// Route navigation history, overlay target, and per-profile space memory.
    pub route_nav: RouteNavState,
    /// Most recent credential-stripped URL copied via shortcut (`Ctrl+Shift+C`).
    pub last_copied_url: Option<String>,
    /// Vertical scroll offset in CSS pixels for internal pages (`axp://` / `browsr://`).
    pub internal_page_scroll_y: u32,
    /// Vertical scroll offset in CSS pixels for Settings and Library navigation sidebars.
    pub internal_nav_scroll_y: f32,
    /// Active filter/search query on `browsr://` Settings and Library pages.
    pub internal_page_filter: String,
    /// Whether the internal-page filter/search input holds keyboard focus.
    pub internal_page_filter_focused: bool,
    /// Fractional pixel wheel accumulator for smooth trackpad scrolling.
    pub wheel_pixel_accum: f64,
    pub(crate) host_backed: bool,
    pub(crate) pending_control_commands: Vec<ShellControlCommand>,
}

impl ShellState {
    /// Create a new host-backed [`ShellState`] with a default profile and main workspace.
    ///
    /// No local tab IDs are minted; tabs arrive via [`Self::apply_host_tab_sync`].
    #[must_use]
    pub fn new(profile_id: &str, initial_url: Option<&str>) -> Self {
        let settings = BrowserSettings {
            onboarding_completed: true,
            ..BrowserSettings::default()
        };
        Self::with_settings_inner(profile_id, initial_url, settings, None, false)
    }

    pub(crate) fn with_settings_inner(
        profile_id: &str,
        initial_url: Option<&str>,
        settings: BrowserSettings,
        data_dir: Option<PathBuf>,
        open_welcome_if_needed: bool,
    ) -> Self {
        let start_url = match initial_url {
            Some(url) => url.to_owned(),
            None if open_welcome_if_needed && !settings.onboarding_completed => {
                WELCOME_URL.to_owned()
            }
            None => "about:blank".to_owned(),
        };
        let workspace = Workspace {
            id: "main".to_owned(),
            name: "Main".to_owned(),
            tabs: Vec::new(),
            active_tab_id: None,
            split_layout: None,
        };
        let accent_rgb = settings.accent_rgb;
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
        let omnibox_text = crate::model_sync::omnibox_display_url(&start_url).to_owned();
        let mut state = Self {
            profiles: vec![profile],
            active_profile_id: profile_id.to_owned(),
            sidebar_mode: SidebarMode::default(),
            theme_mode: ThemeMode::default(),
            omnibox: OmniboxState {
                input: crate::text_input::TextInputState::with_text(omnibox_text.clone()),
                text: omnibox_text,
                focused: false,
            },
            home_search: HomeSearchState::default(),
            find_bar: FindBarState::default(),
            devtools: DevToolsState::default(),
            command_palette: CommandPalette::default(),
            glance: None,
            profile_switcher: ProfileSwitcherState::default(),
            settings,
            extra_settings: DesktopExtraSettings::default(),
            data_dir,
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

    /// Return a shared reference to the currently active profile.
    #[must_use]
    pub fn active_profile(&self) -> Option<&ProfileContainer> {
        self.profiles
            .iter()
            .find(|p| p.meta.id == self.active_profile_id)
    }

    /// Return a mutable reference to the currently active profile.
    pub fn active_profile_mut(&mut self) -> Option<&mut ProfileContainer> {
        let active_id = self.active_profile_id.clone();
        self.profiles.iter_mut().find(|p| p.meta.id == active_id)
    }

    /// Return a shared reference to the currently active workspace.
    #[must_use]
    pub fn active_workspace(&self) -> Option<&Workspace> {
        let profile = self.active_profile()?;
        profile
            .workspaces
            .iter()
            .find(|w| w.id == profile.active_workspace_id)
    }

    /// Return a mutable reference to the currently active workspace.
    pub fn active_workspace_mut(&mut self) -> Option<&mut Workspace> {
        let profile = self.active_profile_mut()?;
        let ws_id = profile.active_workspace_id.clone();
        profile.workspaces.iter_mut().find(|w| w.id == ws_id)
    }

    /// Return a shared reference to the currently active tab.
    #[must_use]
    pub fn active_tab(&self) -> Option<&TabItem> {
        let ws = self.active_workspace()?;
        let id = ws.active_tab_id?;
        ws.tabs.iter().find(|t| t.tab_id == id)
    }

    /// Add a profile to the shell state.
    pub fn add_profile(&mut self, meta: ProfileMeta, workspace: Workspace) {
        let ws_id = workspace.id.clone();
        self.profiles.push(ProfileContainer {
            meta,
            workspaces: vec![workspace],
            active_workspace_id: ws_id,
        });
    }

    /// Return the active `(profile_id, space_id, tab_id)` [`Scope`].
    #[must_use]
    pub fn active_scope(&self) -> Scope {
        let ws = self.active_workspace();
        Scope {
            profile_id: self.active_profile_id.clone(),
            space_id: ws.map(|w| w.id.clone()).unwrap_or_default(),
            tab_id: ws.and_then(|w| w.active_tab_id),
        }
    }

    /// Toggle the pinned state of the active tab, returning its new `is_pinned` value.
    pub fn toggle_pin_active_tab(&mut self) -> bool {
        let Some(ws) = self.active_workspace_mut() else {
            return false;
        };
        let Some(active_id) = ws.active_tab_id else {
            return false;
        };
        let Some(tab) = ws.tabs.iter_mut().find(|t| t.tab_id == active_id) else {
            return false;
        };
        tab.is_pinned = !tab.is_pinned;
        tab.is_pinned
    }

    /// Switch to the profile at zero-based index `idx`, restoring its last visited space.
    pub fn switch_profile_index(&mut self, idx: usize) -> bool {
        let Some((profile_id, ws_id)) = self.profiles.get(idx).map(|p| {
            let remembered = self
                .route_nav
                .last_space_for(&p.meta.id)
                .filter(|sid| p.workspaces.iter().any(|w| w.id == *sid))
                .map(str::to_owned);
            (
                p.meta.id.clone(),
                remembered.unwrap_or_else(|| p.active_workspace_id.clone()),
            )
        }) else {
            return false;
        };
        self.switch_to(&profile_id, &ws_id, None).is_ok()
    }

    /// Adjust the active split-view root ratio by `delta`, clamped to `0.28..=0.72`.
    pub fn resize_split_delta(&mut self, delta: f32) {
        if !delta.is_finite() {
            return;
        }
        let Some(ws) = self.active_workspace_mut() else {
            return;
        };
        if let Some(SplitNode::Split { ratio, .. }) = ws.split_layout.as_mut() {
            *ratio = (*ratio + delta).clamp(0.28, 0.72);
        }
    }

    /// Instantly switch active profile, workspace, and optional tab.
    pub fn switch_to(
        &mut self,
        profile_id: &str,
        workspace_id: &str,
        tab_id: Option<u64>,
    ) -> Result<(), ShellError> {
        let target_idx = self
            .profiles
            .iter()
            .position(|p| p.meta.id == profile_id)
            .ok_or_else(|| ShellError::InvalidState(format!("unknown profile: {profile_id}")))?;
        let ws_idx = self.profiles[target_idx]
            .workspaces
            .iter()
            .position(|w| w.id == workspace_id)
            .ok_or_else(|| {
                ShellError::InvalidState(format!(
                    "unknown workspace '{workspace_id}' in profile '{profile_id}'"
                ))
            })?;
        let next_url = {
            let ws = &mut self.profiles[target_idx].workspaces[ws_idx];
            if let Some(tid) = tab_id {
                let found = ws.tabs.iter().find(|t| t.tab_id == tid).ok_or_else(|| {
                    ShellError::InvalidState(format!(
                        "unknown tab {tid} in workspace '{workspace_id}'"
                    ))
                })?;
                ws.active_tab_id = Some(found.tab_id);
                found.url.clone()
            } else if let Some(active) = ws
                .active_tab_id
                .and_then(|id| ws.tabs.iter().find(|t| t.tab_id == id))
            {
                active.url.clone()
            } else {
                String::new()
            }
        };
        let prev_profile_id = self.active_profile_id.clone();
        let changing_profile = prev_profile_id != profile_id;
        if changing_profile {
            if let Some(prev_profile) = self
                .profiles
                .iter_mut()
                .find(|p| p.meta.id == prev_profile_id)
            {
                let prev_ws_id = prev_profile.active_workspace_id.clone();
                self.route_nav
                    .record_profile_space(&prev_profile_id, &prev_ws_id);
                for ws in &mut prev_profile.workspaces {
                    for tab in &mut ws.tabs {
                        tab.agent_active = false;
                    }
                }
            }
            self.context_menu.close();
            self.popovers.dismiss_all();
            self.modal_dialog.close();
            self.toasts.dismiss();
            self.agent_sessions.disconnect();
            self.command_palette.open = false;
            self.command_palette.query.clear();
            self.command_palette.selected_index = 0;
            self.profile_switcher.open = false;
            self.profile_switcher.query.clear();
            self.profile_switcher.scroll_offset = 0;
            self.find_bar.open = false;
            self.glance = None;
            self.ai_drawer.open = false;
            self.devtools.open = false;
            self.permissions.clear();
        }
        self.profiles[target_idx].active_workspace_id = workspace_id.to_owned();
        self.active_profile_id = profile_id.to_owned();
        let display_url = crate::model_sync::omnibox_display_url(&next_url).to_owned();
        self.omnibox.input.set_text(display_url.clone());
        self.omnibox.text = display_url;
        self.route_nav
            .record_profile_space(profile_id, workspace_id);
        Ok(())
    }

    /// Request opening a new tab via [`ShellControlCommand::CreateTab`], or focus an existing
    /// singleton internal manager/settings tab via [`ShellControlCommand::ActivateTab`].
    ///
    /// Never mints a local tab identifier; returns the focused tab ID when deduplicated, or `0`
    /// until the host reconciles a newly created tab via `apply_host_tab_sync`.
    pub fn open_tab(&mut self, _title: &str, url: &str) -> u64 {
        self.open_or_focus_tab(url)
    }

    /// Request closing `tab_id` via [`ShellControlCommand::CloseTab`].
    ///
    /// Returns `false` until the host confirms removal via `apply_host_tab_sync`.
    pub fn close_tab(&mut self, tab_id: u64) -> bool {
        self.pending_control_commands
            .push(ShellControlCommand::CloseTab { tab_id });
        false
    }

    /// Request splitting the active tab pane by emitting [`ShellControlCommand::CreateTab`].
    ///
    /// Never mints a local tab identifier; returns an error indicating the host must supply the
    /// created tab identifier via `apply_host_tab_sync`.
    pub fn split_active_tab(&mut self, _axis: SplitAxis, url: &str) -> Result<u64, ShellError> {
        self.pending_control_commands
            .push(ShellControlCommand::CreateTab {
                url: (!url.is_empty()).then(|| url.to_owned()),
            });
        Err(ShellError::InvalidState(
            "host-backed split awaits host tab creation".to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_layout_clamps_ratio_and_hit_tests() {
        let mut tree = SplitNode::Leaf { tab_id: 1 };
        assert!(tree.split_tab(1, 2, SplitAxis::Horizontal, 0.99));
        let bounds = PaneRect {
            x: 0.0,
            y: 0.0,
            width: 1000.0,
            height: 600.0,
        };
        let rects = tree.layout_rects(bounds);
        assert_eq!(rects.len(), 2);
        assert!((rects[0].1.width - 900.0).abs() < 0.01);
        assert!((rects[1].1.width - 100.0).abs() < 0.01);

        assert_eq!(
            tree.pane_at_point(bounds, 50.0, 100.0).map(|(id, _)| id),
            Some(1)
        );
        assert_eq!(
            tree.pane_at_point(bounds, 950.0, 100.0).map(|(id, _)| id),
            Some(2)
        );
        assert_eq!(tree.pane_at_point(bounds, 1000.0, 100.0), None);

        let collapsed = tree.remove_tab(1).expect("remaining pane");
        assert_eq!(collapsed, SplitNode::Leaf { tab_id: 2 });
    }

    #[test]
    fn switch_profile_workspace_and_tab() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        let work_ws = Workspace {
            id: "eng".to_owned(),
            name: "Engineering".to_owned(),
            tabs: vec![TabItem {
                tab_id: 99,
                title: "Docs".to_owned(),
                url: "https://docs.example.org".to_owned(),
                is_pinned: true,
                tls_secure: true,
                agent_active: true,
            }],
            active_tab_id: Some(99),
            split_layout: Some(SplitNode::Leaf { tab_id: 99 }),
        };
        state.add_profile(
            ProfileMeta::preset("work", "Work", "W", [20, 180, 90], [211, 241, 229], false),
            work_ws,
        );

        state
            .switch_to("work", "eng", Some(99))
            .expect("switch succeeds");
        assert_eq!(state.active_profile_id, "work");
        assert_eq!(state.active_tab().map(|t| t.tab_id), Some(99));
        assert_eq!(state.omnibox.text, "https://docs.example.org");
    }

    #[test]
    fn command_palette_fuzzy_matches_entries() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[
                (10, "Example".to_owned(), "https://example.com".to_owned()),
                (
                    11,
                    "Rust Lang".to_owned(),
                    "https://www.rust-lang.org".to_owned(),
                ),
            ],
            Some(11),
        );
        state.command_palette.query = "rst".to_owned();
        let hits = state.command_palette.matching_entries(&state);
        assert!(hits.iter().any(|e| e.label == "Rust Lang"));
    }

    #[test]
    fn toggles_chrome_overlays_and_glance() {
        let mut state = ShellState::new("default", None);
        assert_eq!(state.sidebar_mode, SidebarMode::VerticalExpanded);
        assert_eq!(state.toggle_sidebar(), SidebarMode::VerticalCompact);
        assert!(state.toggle_command_palette());
        assert!(state.toggle_find_bar());
        assert!(state.toggle_devtools());
        state.open_glance("https://preview.example", "Preview");
        assert!(state.glance.is_some());
        state.close_glance();
        assert!(state.glance.is_none());
    }
}
