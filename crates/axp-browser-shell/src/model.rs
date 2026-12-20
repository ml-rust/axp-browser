//! Desktop shell state model (`Profile -> Workspace -> Tab`), split layouts,
//! command palette, omnibox, find bar, glance modal, and DevTools state.

use std::collections::HashMap;
use std::path::PathBuf;

use axp_browser_proto::{BrowserSettings, ExtensionEntry, SettingsCategory, WELCOME_URL};

use crate::bookmarks::BookmarkEntry;
use crate::chrome::PixelRect;
use crate::daily_data::{DownloadEntry, HistoryEntry, SavedLoginEntry};
use crate::devtools::DevToolsState;
use crate::error::ShellError;
use crate::palette::CommandPalette;
use crate::tokens::{
    MAX_VISIBLE_PROFILE_ROWS, ProfileSwitcherState, derive_initials, derive_tint_rgb,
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

/// Sidebar layout mode for tabs and workspaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarMode {
    /// Vertical sidebar showing icons and full tab titles.
    #[default]
    VerticalExpanded,
    /// Narrow icon-only vertical sidebar.
    VerticalCompact,
    /// Classic horizontal top tab strip.
    TopTabStrip,
    /// Auto-hiding sidebar that reveals on hover or shortcut.
    AutoHide,
}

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
    next_tab_id: u64,
}

impl ShellState {
    /// Create a new [`ShellState`] with a default profile, main workspace, and initial tab.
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
        let initial_tab = TabItem {
            tab_id: 1,
            title: start_url.clone(),
            url: start_url.clone(),
            is_pinned: false,
            tls_secure: start_url.starts_with("https://"),
            agent_active: false,
        };
        let workspace = Workspace {
            id: "main".to_owned(),
            name: "Main".to_owned(),
            tabs: vec![initial_tab],
            active_tab_id: Some(1),
            split_layout: Some(SplitNode::Leaf { tab_id: 1 }),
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
        let mut state = Self {
            profiles: vec![profile],
            active_profile_id: profile_id.to_owned(),
            sidebar_mode: SidebarMode::default(),
            theme_mode: ThemeMode::default(),
            omnibox: OmniboxState {
                text: start_url,
                focused: false,
            },
            find_bar: FindBarState::default(),
            devtools: DevToolsState::default(),
            command_palette: CommandPalette::default(),
            glance: None,
            profile_switcher: ProfileSwitcherState::default(),
            settings,
            data_dir,
            active_settings_category: SettingsCategory::Appearance,
            custom_rule_input: String::new(),
            custom_rule_editor_focused: false,
            scroll_offsets: HashMap::new(),
            bookmarks: Vec::new(),
            history: Vec::new(),
            downloads: Vec::new(),
            saved_logins: Vec::new(),
            extensions: Vec::new(),
            next_tab_id: 2,
        };
        state.sync_from_settings();
        state
    }

    /// Ensure the next allocated tab identifier is at least `min_id`.
    pub(crate) fn set_min_next_tab_id(&mut self, min_id: u64) {
        if self.next_tab_id < min_id {
            self.next_tab_id = min_id;
        }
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

    /// Instantly switch active profile, workspace, and optional tab.
    pub fn switch_to(
        &mut self,
        profile_id: &str,
        workspace_id: &str,
        tab_id: Option<u64>,
    ) -> Result<(), ShellError> {
        let profile = self
            .profiles
            .iter_mut()
            .find(|p| p.meta.id == profile_id)
            .ok_or_else(|| ShellError::InvalidState(format!("unknown profile: {profile_id}")))?;
        let ws = profile
            .workspaces
            .iter_mut()
            .find(|w| w.id == workspace_id)
            .ok_or_else(|| {
                ShellError::InvalidState(format!(
                    "unknown workspace '{workspace_id}' in profile '{profile_id}'"
                ))
            })?;
        if let Some(tid) = tab_id {
            let found = ws.tabs.iter().find(|t| t.tab_id == tid).ok_or_else(|| {
                ShellError::InvalidState(format!("unknown tab {tid} in workspace '{workspace_id}'"))
            })?;
            ws.active_tab_id = Some(found.tab_id);
            self.omnibox.text = found.url.clone();
        } else if let Some(active) = ws
            .active_tab_id
            .and_then(|id| ws.tabs.iter().find(|t| t.tab_id == id))
        {
            self.omnibox.text = active.url.clone();
        } else {
            self.omnibox.text.clear();
        }
        profile.active_workspace_id = workspace_id.to_owned();
        self.active_profile_id = profile_id.to_owned();
        Ok(())
    }

    /// Open a new tab in the active workspace and focus it.
    pub fn open_tab(&mut self, title: &str, url: &str) -> u64 {
        let tab_id = self.next_tab_id;
        self.next_tab_id = self.next_tab_id.saturating_add(1);
        let item = TabItem {
            tab_id,
            title: title.to_owned(),
            url: url.to_owned(),
            is_pinned: false,
            tls_secure: url.starts_with("https://"),
            agent_active: false,
        };
        if let Some(ws) = self.active_workspace_mut() {
            ws.tabs.push(item);
            ws.active_tab_id = Some(tab_id);
            if ws.split_layout.is_none() {
                ws.split_layout = Some(SplitNode::Leaf { tab_id });
            }
        }
        self.omnibox.text = url.to_owned();
        tab_id
    }

    /// Close a tab by ID in the active workspace and update split layout / active tab.
    pub fn close_tab(&mut self, tab_id: u64) -> bool {
        let next_url = {
            let Some(ws) = self.active_workspace_mut() else {
                return false;
            };
            let prev_len = ws.tabs.len();
            ws.tabs.retain(|t| t.tab_id != tab_id);
            if ws.tabs.len() == prev_len {
                return false;
            }
            ws.split_layout = ws
                .split_layout
                .take()
                .and_then(|tree| tree.remove_tab(tab_id));
            if ws.active_tab_id == Some(tab_id) {
                ws.active_tab_id = ws.tabs.last().map(|t| t.tab_id);
            }
            if ws.split_layout.is_none()
                && let Some(active) = ws.active_tab_id
            {
                ws.split_layout = Some(SplitNode::Leaf { tab_id: active });
            }
            ws.active_tab_id
                .and_then(|id| ws.tabs.iter().find(|t| t.tab_id == id))
                .map(|t| t.url.clone())
        };
        match next_url {
            Some(url) => self.omnibox.text = url,
            None => self.omnibox.text.clear(),
        }
        true
    }

    /// Split the active tab pane along `axis`, creating a new tab inside the new pane.
    pub fn split_active_tab(&mut self, axis: SplitAxis, url: &str) -> Result<u64, ShellError> {
        let active_id = self
            .active_workspace()
            .and_then(|ws| ws.active_tab_id)
            .ok_or_else(|| ShellError::InvalidState("no active tab to split".to_owned()))?;
        let new_tab_id = self.next_tab_id;
        self.next_tab_id = self.next_tab_id.saturating_add(1);
        let item = TabItem {
            tab_id: new_tab_id,
            title: url.to_owned(),
            url: url.to_owned(),
            is_pinned: false,
            tls_secure: url.starts_with("https://"),
            agent_active: false,
        };
        let ws = self
            .active_workspace_mut()
            .ok_or_else(|| ShellError::InvalidState("no active workspace".to_owned()))?;
        ws.tabs.push(item);
        match ws.split_layout.as_mut() {
            Some(tree) => {
                if !tree.split_tab(active_id, new_tab_id, axis, 0.5) {
                    *tree = SplitNode::Split {
                        axis,
                        ratio: 0.5,
                        first: Box::new(SplitNode::Leaf { tab_id: active_id }),
                        second: Box::new(SplitNode::Leaf { tab_id: new_tab_id }),
                    };
                }
            }
            None => {
                ws.split_layout = Some(SplitNode::Split {
                    axis,
                    ratio: 0.5,
                    first: Box::new(SplitNode::Leaf { tab_id: active_id }),
                    second: Box::new(SplitNode::Leaf { tab_id: new_tab_id }),
                });
            }
        }
        Ok(new_tab_id)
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

    /// Toggle visibility of the top-bar profile switcher popover.
    pub fn toggle_profile_switcher(&mut self) -> bool {
        self.profile_switcher.open = !self.profile_switcher.open;
        if !self.profile_switcher.open {
            self.profile_switcher.query.clear();
            self.profile_switcher.scroll_offset = 0;
        }
        self.profile_switcher.open
    }

    /// Replace the profile switcher search query and reset its scroll offset.
    pub fn set_profile_switcher_query(&mut self, query: String) {
        self.profile_switcher.query = query;
        self.profile_switcher.scroll_offset = 0;
    }

    /// Return profiles matching the switcher query (case-insensitive on name or ID).
    #[must_use]
    pub fn filtered_profiles(&self) -> Vec<&ProfileMeta> {
        let q = self.profile_switcher.query.trim().to_ascii_lowercase();
        self.profiles
            .iter()
            .map(|p| &p.meta)
            .filter(|m| {
                q.is_empty()
                    || m.display_name.to_ascii_lowercase().contains(&q)
                    || m.id.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    /// Switch active profile by ID and close the switcher popover.
    pub fn select_profile(&mut self, profile_id: &str) -> bool {
        let Some(ws_id) = self
            .profiles
            .iter()
            .find(|p| p.meta.id == profile_id)
            .map(|p| p.active_workspace_id.clone())
        else {
            return false;
        };
        if self.switch_to(profile_id, &ws_id, None).is_err() {
            return false;
        }
        self.profile_switcher.open = false;
        self.profile_switcher.query.clear();
        self.profile_switcher.scroll_offset = 0;
        true
    }

    /// Adjust the profile switcher scroll offset, clamped to valid row bounds.
    pub fn scroll_profile_switcher(&mut self, delta: isize) {
        let total = self.filtered_profiles().len();
        let max_offset = total.saturating_sub(MAX_VISIBLE_PROFILE_ROWS);
        let next = self
            .profile_switcher
            .scroll_offset
            .saturating_add_signed(delta);
        self.profile_switcher.scroll_offset = next.min(max_offset);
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
        state.open_tab("Rust Lang", "https://www.rust-lang.org");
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
