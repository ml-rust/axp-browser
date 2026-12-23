//! Pure-Rust window-independent layout geometry and chrome descriptor types.

use serde::{Deserialize, Serialize};

/// Axis-aligned integer pixel rectangle in logical window coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PixelRect {
    /// Left pixel coordinate.
    pub x: u32,
    /// Top pixel coordinate.
    pub y: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl PixelRect {
    /// Empty zero-area rectangle at the origin.
    pub const ZERO: Self = Self {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };

    /// Return `true` when `(x, y)` lies inside `[self.x, self.x + width) x [self.y, self.y + height)`.
    #[must_use]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        if !x.is_finite() || !y.is_finite() || self.width == 0 || self.height == 0 {
            return false;
        }
        let left = self.x as f32;
        let top = self.y as f32;
        let right = self.x.saturating_add(self.width) as f32;
        let bottom = self.y.saturating_add(self.height) as f32;
        x >= left && x < right && y >= top && y < bottom
    }

    /// Return `true` when both `width` and `height` are strictly positive.
    #[must_use]
    pub const fn is_non_empty(&self) -> bool {
        self.width > 0 && self.height > 0
    }

    /// Center point `(cx, cy)` of this rectangle in logical pixels.
    #[must_use]
    pub fn center(&self) -> (f32, f32) {
        (
            self.x as f32 + (self.width as f32) * 0.5,
            self.y as f32 + (self.height as f32) * 0.5,
        )
    }
}

/// Sidebar layout mode for tabs and workspaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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

/// Active tab inside the developer tools panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevToolsTab {
    /// DOM tree inspector.
    #[default]
    Dom,
    /// Computed CSS inspector.
    Css,
    /// Network request log.
    Network,
    /// JavaScript console output.
    Console,
    /// Script and asset sources debugger.
    Sources,
    /// Performance timeline profiler.
    Performance,
    /// Storage and cache inspector.
    Storage,
    /// AXP semantic projection inspector.
    AxpSemantic,
}

impl DevToolsTab {
    /// Ordered tabs displayed inside the DevTools dock tab strip.
    pub const ALL: [Self; 8] = [
        Self::Dom,
        Self::Css,
        Self::Network,
        Self::Console,
        Self::Sources,
        Self::Performance,
        Self::Storage,
        Self::AxpSemantic,
    ];

    /// Short uppercase label for rendering in the DevTools tab strip.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dom => "DOM",
            Self::Css => "CSS",
            Self::Network => "NET",
            Self::Console => "CON",
            Self::Sources => "SRC",
            Self::Performance => "PERF",
            Self::Storage => "STOR",
            Self::AxpSemantic => "AXP",
        }
    }
}

/// Minimal tab descriptor required for chrome layout and control tree construction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabLayoutItem {
    /// Stable tab identifier unique within the window.
    pub tab_id: u64,
    /// Current document title.
    pub title: String,
    /// Current URL string.
    pub url: String,
    /// Whether this tab is the active foreground tab.
    pub active: bool,
    /// Whether an agent currently holds active control of this tab.
    pub agent_active: bool,
}

/// Minimal profile row descriptor for the profile switcher popover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileRowInput {
    /// Stable profile identifier.
    pub id: String,
    /// User-facing profile name.
    pub name: String,
}

/// Window-independent input snapshot used to compute [`ChromeLayout`] and build controls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutInput {
    /// Owning window or popup identifier.
    pub window_id: u64,
    /// Active tab layout mode.
    pub sidebar_mode: SidebarMode,
    /// Ordered tabs visible in the active workspace.
    pub tabs: Vec<TabLayoutItem>,
    /// Optional explicit split-pane rectangles as `(tab_id, rect)`.
    pub split_panes: Option<Vec<(u64, PixelRect)>>,
    /// Whether the optional Home button is displayed in the toolbar.
    pub show_home_button: bool,
    /// Current omnibox text value.
    pub omnibox_text: String,
    /// Whether the omnibox currently holds keyboard focus.
    pub omnibox_focused: bool,
    /// Display name of the currently active profile.
    pub active_profile_name: String,
    /// Whether the profile switcher popover is currently open.
    pub profile_switcher_open: bool,
    /// Profiles listed inside the switcher popover.
    pub profile_rows: Vec<ProfileRowInput>,
    /// Scroll offset into `profile_rows`.
    pub profile_scroll_offset: usize,
    /// Whether the DevTools dock is currently open.
    pub devtools_open: bool,
    /// Currently selected tab inside the DevTools dock.
    pub devtools_active_tab: DevToolsTab,
    /// Whether dark theme is currently active.
    pub theme_dark: bool,
    /// Monotonic UI state revision recorded on emitted controls.
    pub revision: u64,
}

impl Default for LayoutInput {
    fn default() -> Self {
        Self {
            window_id: 1,
            sidebar_mode: SidebarMode::VerticalExpanded,
            tabs: Vec::new(),
            split_panes: None,
            show_home_button: false,
            omnibox_text: String::new(),
            omnibox_focused: false,
            active_profile_name: "Default".to_owned(),
            profile_switcher_open: false,
            profile_rows: Vec::new(),
            profile_scroll_offset: 0,
            devtools_open: false,
            devtools_active_tab: DevToolsTab::Dom,
            theme_dark: false,
            revision: 0,
        }
    }
}

/// Computed layout regions for browser chrome and split web panes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChromeLayout {
    /// Total window width in pixels.
    pub window_w: u32,
    /// Total window height in pixels.
    pub window_h: u32,
    /// Left-edge profile accent stripe (zero width in `TopTabStrip` mode).
    pub accent_rail: PixelRect,
    /// Vertical left sidebar region, when visible (`None` in `TopTabStrip` and `AutoHide`).
    pub sidebar: Option<PixelRect>,
    /// Horizontal top tab strip region when `SidebarMode::TopTabStrip` is active.
    pub top_tab_strip: Option<PixelRect>,
    /// Interactive tab pill rectangles as `(tab_id, rect)`.
    pub tab_rects: Vec<(u64, PixelRect)>,
    /// Top toolbar region containing the omnibox, layout toggle, and profile button.
    pub omnibox: PixelRect,
    /// Icon button in the top toolbar that toggles light/dark theme.
    pub theme_button: PixelRect,
    /// Icon button in the top toolbar that opens settings.
    pub settings_button: PixelRect,
    /// Optional Home button shown when `LayoutInput::show_home_button` is enabled.
    pub home_button: Option<PixelRect>,
    /// Button in the sidebar header or top tab strip that opens a new tab.
    pub new_tab_button: PixelRect,
    /// Button in the top toolbar that toggles between top tabs and sidebar layouts.
    pub layout_toggle_button: PixelRect,
    /// Single top-bar profile selector pill.
    pub profile_button: PixelRect,
    /// Dropdown popover anchored below `profile_button` when the switcher is open.
    pub profile_switcher_popover: Option<PixelRect>,
    /// Clickable rows inside the profile switcher popover as `(profile_id, rect)`.
    pub profile_switcher_rows: Vec<(String, PixelRect)>,
    /// Optional agent-takeover banner when the active tab has `agent_active == true`.
    pub takeover_banner: Option<PixelRect>,
    /// Optional DevTools dock rectangle anchored to the bottom of `content`.
    pub devtools_dock: Option<PixelRect>,
    /// Clickable tab header rectangles inside `devtools_dock` as `(tab, rect)`.
    pub devtools_tab_rects: Vec<(DevToolsTab, PixelRect)>,
    /// Content area reserved for web panes.
    pub content: PixelRect,
    /// Individual pane rectangles inside `content` as `(tab_id, rect)`.
    pub panes: Vec<(u64, PixelRect)>,
}

/// Target element identified by hit-testing a window coordinate.
///
/// Mirrors all 14 variants of `axp-browser-shell::chrome::ChromeHitTarget`.
#[derive(Debug, Clone, PartialEq)]
pub enum ChromeHitTarget {
    /// Click landed on a tab pill.
    Tab(u64),
    /// Click landed inside the omnibox toolbar.
    Omnibox,
    /// Click landed on the theme toggle icon button in the top toolbar.
    ThemeToggle,
    /// Click landed on the settings gear button in the top toolbar.
    SettingsButton,
    /// Click landed on the optional Home button in the top toolbar.
    Home,
    /// Click landed on the new-tab (`+`) button.
    NewTabButton,
    /// Click landed on the tab-layout toggle button in the top toolbar.
    LayoutToggle,
    /// Click landed on the top-bar profile selector pill.
    ProfileButton,
    /// Click landed on a profile row inside the open switcher popover.
    ProfileSwitcherItem(String),
    /// Click landed on the agent-takeover banner.
    TakeoverBanner,
    /// Click landed on a tab header inside the open DevTools dock.
    DevToolsTab(DevToolsTab),
    /// Click landed inside the open DevTools dock body.
    DevToolsBody,
    /// Click landed inside a web pane, with pane-local coordinates.
    ContentPane {
        /// Identifier of the pane's tab.
        tab_id: u64,
        /// X offset relative to the pane's left edge.
        local_x: f32,
        /// Y offset relative to the pane's top edge.
        local_y: f32,
    },
    /// Click landed on non-interactive chrome background.
    ChromeBackground,
}
