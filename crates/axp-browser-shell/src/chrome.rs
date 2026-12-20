//! Pure-Rust cross-OS browser chrome layout and hit-testing.

use crate::devtools::DevToolsTab;
use crate::model::{PaneRect, ShellState, SidebarMode, TabItem};
use crate::tokens::{
    MAX_VISIBLE_PROFILE_ROWS, SIDEBAR_COMPACT_WIDTH, SIDEBAR_EXPANDED_WIDTH, TAB_STRIP_HEIGHT,
    TOOLBAR_HEIGHT,
};

const ACCENT_RAIL_W: u32 = 4;
const TAKEOVER_BANNER_H: u32 = 28;
const TAB_PILL_H: u32 = 34;
const TAB_PILL_GAP: u32 = 4;
const TOOLBAR_BTN_GAP: u32 = 8;
const TOOLBAR_BTN_PAD_X: u32 = 10;
const LAYOUT_TOGGLE_W: u32 = 64;
const ICON_BTN_W: u32 = 30;
const BRAND_HEADER_H: u32 = 44;
const PROFILE_BUTTON_W: u32 = 148;
const PROFILE_POPOVER_W: u32 = 240;
const PROFILE_SEARCH_H: u32 = 34;
const PROFILE_ROW_H: u32 = 34;
const PROFILE_FOOTER_H: u32 = 26;

/// Axis-aligned integer pixel rectangle in logical window coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
}

/// Computed layout regions for browser chrome and split web panes.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// Icon button in the top toolbar that opens `browsr://settings`.
    pub settings_button: PixelRect,
    /// Optional Home button shown when `BrowserSettings::show_home_button` is enabled.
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

struct SidebarLayout {
    sidebar: Option<PixelRect>,
    top_tab_strip: Option<PixelRect>,
    tab_rects: Vec<(u64, PixelRect)>,
    new_tab_button: PixelRect,
    col_x: u32,
    col_y: u32,
    col_w: u32,
    col_h: u32,
}

/// Compute non-overlapping chrome and pane rectangles for the given shell state and window size.
#[must_use]
pub fn compute_chrome_layout(state: &ShellState, width: u32, height: u32) -> ChromeLayout {
    let rail_w = if state.sidebar_mode == SidebarMode::TopTabStrip {
        0
    } else {
        ACCENT_RAIL_W.min(width)
    };
    let accent_rail = PixelRect {
        x: 0,
        y: 0,
        width: rail_w,
        height,
    };
    let tabs: Vec<&TabItem> = state
        .active_workspace()
        .map(|ws| ws.tabs.iter().collect())
        .unwrap_or_default();

    let SidebarLayout {
        sidebar,
        top_tab_strip,
        tab_rects,
        new_tab_button,
        col_x,
        col_y,
        col_w,
        col_h,
    } = layout_sidebar_and_tabs(state.sidebar_mode, &tabs, rail_w, width, height);

    let omnibox_h = TOOLBAR_HEIGHT.min(col_h);
    let omnibox = PixelRect {
        x: col_x,
        y: col_y,
        width: col_w,
        height: omnibox_h,
    };
    let (theme_button, settings_button, layout_toggle_button, profile_button) =
        layout_toolbar_buttons(omnibox);
    let home_button = layout_home_button(state.settings.show_home_button, omnibox, theme_button);
    let (profile_switcher_popover, profile_switcher_rows) =
        layout_profile_switcher(state, profile_button, width, height);

    let after_bar_y = col_y.saturating_add(omnibox_h);
    let after_bar_h = col_h.saturating_sub(omnibox_h);
    let (takeover_banner, next_y, rem_h) = layout_takeover_banner(
        state.active_tab().is_some_and(|t| t.agent_active),
        col_x,
        col_w,
        after_bar_y,
        after_bar_h,
    );

    let content = PixelRect {
        x: col_x,
        y: next_y,
        width: col_w,
        height: rem_h,
    };
    let (devtools_dock, devtools_tab_rects) = layout_devtools_dock(state, content);
    let panes = layout_content_panes(state, content);

    ChromeLayout {
        window_w: width,
        window_h: height,
        accent_rail,
        sidebar,
        top_tab_strip,
        tab_rects,
        omnibox,
        theme_button,
        settings_button,
        home_button,
        new_tab_button,
        layout_toggle_button,
        profile_button,
        profile_switcher_popover,
        profile_switcher_rows,
        takeover_banner,
        devtools_dock,
        devtools_tab_rects,
        content,
        panes,
    }
}

fn layout_home_button(
    show: bool,
    omnibox: PixelRect,
    theme_button: PixelRect,
) -> Option<PixelRect> {
    if !show || omnibox.width < 440 {
        return None;
    }
    let gap = 6u32;
    let x = theme_button.x.saturating_sub(gap + ICON_BTN_W);
    Some(PixelRect {
        x,
        y: theme_button.y,
        width: ICON_BTN_W,
        height: theme_button.height,
    })
}

fn layout_takeover_banner(
    agent_active: bool,
    col_x: u32,
    col_w: u32,
    y: u32,
    rem_h: u32,
) -> (Option<PixelRect>, u32, u32) {
    if !agent_active || rem_h == 0 {
        return (None, y, rem_h);
    }
    let banner_h = TAKEOVER_BANNER_H.min(rem_h);
    let rect = PixelRect {
        x: col_x,
        y,
        width: col_w,
        height: banner_h,
    };
    (
        Some(rect),
        y.saturating_add(banner_h),
        rem_h.saturating_sub(banner_h),
    )
}

fn layout_devtools_dock(
    state: &ShellState,
    content: PixelRect,
) -> (Option<PixelRect>, Vec<(DevToolsTab, PixelRect)>) {
    if !state.devtools.open || content.width == 0 || content.height == 0 {
        return (None, Vec::new());
    }
    let h = 180u32.min(content.height / 2).max(28.min(content.height));
    let dock = PixelRect {
        x: content.x,
        y: content.y.saturating_add(content.height).saturating_sub(h),
        width: content.width,
        height: h,
    };
    let tab_bar_h = 30u32.min(dock.height);
    let tab_w = 56u32;
    let mut tx = dock.x.saturating_add(6);
    let max_x = dock.x.saturating_add(dock.width);
    let mut tabs = Vec::with_capacity(DevToolsTab::ALL.len());
    for tab in DevToolsTab::ALL {
        if tx >= max_x {
            break;
        }
        let w = tab_w.min(max_x.saturating_sub(tx));
        tabs.push((
            tab,
            PixelRect {
                x: tx,
                y: dock.y,
                width: w,
                height: tab_bar_h,
            },
        ));
        tx = tx.saturating_add(w).saturating_add(4);
    }
    (Some(dock), tabs)
}

fn layout_toolbar_buttons(omnibox: PixelRect) -> (PixelRect, PixelRect, PixelRect, PixelRect) {
    let pad_y = 12u32.min(omnibox.height / 4);
    let btn_h = omnibox.height.saturating_sub(pad_y.saturating_mul(2));
    let btn_y = omnibox.y.saturating_add(pad_y);
    let right_edge = omnibox
        .x
        .saturating_add(omnibox.width)
        .saturating_sub(TOOLBAR_BTN_PAD_X.min(omnibox.width / 4));

    let max_profile_w = omnibox.width / 3;
    let profile_w = PROFILE_BUTTON_W.min(max_profile_w);
    let profile_x = right_edge.saturating_sub(profile_w);
    let profile_button = PixelRect {
        x: profile_x,
        y: btn_y,
        width: profile_w,
        height: btn_h,
    };

    let toggle_w = LAYOUT_TOGGLE_W.min(profile_x.saturating_sub(omnibox.x));
    let toggle_right = profile_x.saturating_sub(TOOLBAR_BTN_GAP);
    let toggle_x = toggle_right.saturating_sub(toggle_w).max(omnibox.x);
    let actual_toggle_w = toggle_right.saturating_sub(toggle_x);
    let layout_toggle_button = PixelRect {
        x: toggle_x,
        y: btn_y,
        width: actual_toggle_w,
        height: btn_h,
    };

    let icon_gap = 6u32;
    let settings_right = toggle_x.saturating_sub(icon_gap);
    let settings_w = if omnibox.width >= 360 {
        ICON_BTN_W.min(settings_right.saturating_sub(omnibox.x))
    } else {
        0
    };
    let settings_x = settings_right.saturating_sub(settings_w);
    let settings_button = PixelRect {
        x: settings_x,
        y: btn_y,
        width: settings_w,
        height: btn_h,
    };

    let theme_right = settings_x.saturating_sub(icon_gap);
    let theme_w = if omnibox.width >= 400 {
        ICON_BTN_W.min(theme_right.saturating_sub(omnibox.x))
    } else {
        0
    };
    let theme_x = theme_right.saturating_sub(theme_w);
    let theme_button = PixelRect {
        x: theme_x,
        y: btn_y,
        width: theme_w,
        height: btn_h,
    };

    (
        theme_button,
        settings_button,
        layout_toggle_button,
        profile_button,
    )
}

fn layout_profile_switcher(
    state: &ShellState,
    profile_button: PixelRect,
    window_w: u32,
    window_h: u32,
) -> (Option<PixelRect>, Vec<(String, PixelRect)>) {
    if !state.profile_switcher.open {
        return (None, Vec::new());
    }
    let filtered = state.filtered_profiles();
    let total = filtered.len();
    let max_offset = total.saturating_sub(MAX_VISIBLE_PROFILE_ROWS);
    let offset = state.profile_switcher.scroll_offset.min(max_offset);
    let visible_count = total.saturating_sub(offset).min(MAX_VISIBLE_PROFILE_ROWS);
    let has_footer = total > MAX_VISIBLE_PROFILE_ROWS;

    let pop_w = PROFILE_POPOVER_W.min(window_w.saturating_sub(8).max(1));
    let btn_right = profile_button.x.saturating_add(profile_button.width);
    let pop_x = btn_right
        .saturating_sub(pop_w)
        .min(window_w.saturating_sub(pop_w));
    let pop_y = profile_button
        .y
        .saturating_add(profile_button.height)
        .saturating_add(6)
        .min(window_h);

    let rows_h = u32::try_from(visible_count)
        .unwrap_or(0)
        .saturating_mul(PROFILE_ROW_H);
    let footer_h = if has_footer { PROFILE_FOOTER_H } else { 0 };
    let desired_h = PROFILE_SEARCH_H
        .saturating_add(rows_h)
        .saturating_add(footer_h)
        .saturating_add(8);
    let pop_h = desired_h.min(window_h.saturating_sub(pop_y));

    let popover = PixelRect {
        x: pop_x,
        y: pop_y,
        width: pop_w,
        height: pop_h,
    };

    let mut rows = Vec::with_capacity(visible_count);
    let mut y = pop_y.saturating_add(PROFILE_SEARCH_H.saturating_add(4));
    let bottom_limit = pop_y.saturating_add(pop_h).saturating_sub(footer_h);
    let row_x = pop_x.saturating_add(4);
    let row_w = pop_w.saturating_sub(8);
    for meta in filtered.into_iter().skip(offset).take(visible_count) {
        if row_w == 0 || y >= bottom_limit {
            break;
        }
        let h = PROFILE_ROW_H.min(bottom_limit.saturating_sub(y));
        rows.push((
            meta.id.clone(),
            PixelRect {
                x: row_x,
                y,
                width: row_w,
                height: h,
            },
        ));
        y = y.saturating_add(h);
    }

    (Some(popover), rows)
}

fn layout_sidebar_and_tabs(
    mode: SidebarMode,
    tabs: &[&TabItem],
    rail_w: u32,
    width: u32,
    height: u32,
) -> SidebarLayout {
    let empty_btn = PixelRect {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };
    let avail_w = width.saturating_sub(rail_w);
    match mode {
        SidebarMode::VerticalExpanded | SidebarMode::VerticalCompact => {
            let expanded = mode == SidebarMode::VerticalExpanded;
            let target = if expanded {
                SIDEBAR_EXPANDED_WIDTH
            } else {
                SIDEBAR_COMPACT_WIDTH
            };
            let sb_w = target.min(avail_w);
            let sidebar = PixelRect {
                x: rail_w,
                y: 0,
                width: sb_w,
                height,
            };
            let top_offset = if expanded { BRAND_HEADER_H } else { 8 };
            let tab_rects = layout_vertical_tab_pills(sidebar, tabs, top_offset);
            let new_tab_button = if expanded && sb_w >= 80 && height >= BRAND_HEADER_H {
                PixelRect {
                    x: sidebar.x.saturating_add(sidebar.width).saturating_sub(36),
                    y: sidebar.y.saturating_add(8),
                    width: 28,
                    height: 28,
                }
            } else {
                empty_btn
            };
            SidebarLayout {
                sidebar: Some(sidebar),
                top_tab_strip: None,
                tab_rects,
                new_tab_button,
                col_x: rail_w.saturating_add(sb_w),
                col_y: 0,
                col_w: avail_w.saturating_sub(sb_w),
                col_h: height,
            }
        }
        SidebarMode::TopTabStrip => {
            let strip_h = TAB_STRIP_HEIGHT.min(height);
            let strip = PixelRect {
                x: 0,
                y: 0,
                width,
                height: strip_h,
            };
            let tab_rects = layout_horizontal_tab_pills(strip, tabs);
            let new_tab_button = if width >= 120 && strip_h >= 24 {
                PixelRect {
                    x: strip.x.saturating_add(strip.width).saturating_sub(34),
                    y: strip.y.saturating_add(strip_h.saturating_sub(26) / 2),
                    width: 26,
                    height: 26,
                }
            } else {
                empty_btn
            };
            SidebarLayout {
                sidebar: None,
                top_tab_strip: Some(strip),
                tab_rects,
                new_tab_button,
                col_x: 0,
                col_y: strip_h,
                col_w: width,
                col_h: height.saturating_sub(strip_h),
            }
        }
        SidebarMode::AutoHide => SidebarLayout {
            sidebar: None,
            top_tab_strip: None,
            tab_rects: Vec::new(),
            new_tab_button: empty_btn,
            col_x: rail_w,
            col_y: 0,
            col_w: avail_w,
            col_h: height,
        },
    }
}

fn layout_vertical_tab_pills(
    sidebar: PixelRect,
    tabs: &[&TabItem],
    top_offset: u32,
) -> Vec<(u64, PixelRect)> {
    let pad = 6u32.min(sidebar.width / 4);
    let pill_w = sidebar.width.saturating_sub(pad.saturating_mul(2));
    let mut y = sidebar.y.saturating_add(top_offset);
    let max_y = sidebar.y.saturating_add(sidebar.height);
    let mut out = Vec::with_capacity(tabs.len());
    for tab in tabs {
        if pill_w == 0 || y >= max_y {
            break;
        }
        let h = TAB_PILL_H.min(max_y.saturating_sub(y));
        out.push((
            tab.tab_id,
            PixelRect {
                x: sidebar.x.saturating_add(pad),
                y,
                width: pill_w,
                height: h,
            },
        ));
        y = y.saturating_add(h).saturating_add(TAB_PILL_GAP);
    }
    out
}

fn layout_horizontal_tab_pills(strip: PixelRect, tabs: &[&TabItem]) -> Vec<(u64, PixelRect)> {
    if tabs.is_empty() || strip.width == 0 || strip.height == 0 {
        return Vec::new();
    }
    let pad = 4u32;
    let count = u32::try_from(tabs.len()).unwrap_or(u32::MAX).max(1);
    let gaps = count.saturating_sub(1).saturating_mul(TAB_PILL_GAP);
    let usable_w = strip
        .width
        .saturating_sub(pad.saturating_mul(2))
        .saturating_sub(if strip.width >= 120 { 36 } else { 0 })
        .saturating_sub(gaps);
    let pill_w = (usable_w / count).clamp(1, 200).min(usable_w.max(1));
    let pill_h = strip.height.saturating_sub(pad.saturating_mul(2)).max(1);
    let max_x = strip.x.saturating_add(strip.width);
    let mut x = strip.x.saturating_add(pad);
    let mut out = Vec::with_capacity(tabs.len());
    for tab in tabs {
        if x >= max_x {
            break;
        }
        let w = pill_w.min(max_x.saturating_sub(x));
        out.push((
            tab.tab_id,
            PixelRect {
                x,
                y: strip
                    .y
                    .saturating_add(pad.min(strip.height.saturating_sub(1))),
                width: w,
                height: pill_h.min(strip.height),
            },
        ));
        x = x.saturating_add(w).saturating_add(TAB_PILL_GAP);
    }
    out
}

fn layout_content_panes(state: &ShellState, content: PixelRect) -> Vec<(u64, PixelRect)> {
    if content.width == 0 || content.height == 0 {
        return Vec::new();
    }
    let Some(ws) = state.active_workspace() else {
        return Vec::new();
    };
    if let Some(tree) = ws.split_layout.as_ref() {
        let bounds = PaneRect {
            x: content.x as f32,
            y: content.y as f32,
            width: content.width as f32,
            height: content.height as f32,
        };
        let c_right = content.x.saturating_add(content.width);
        let c_bottom = content.y.saturating_add(content.height);
        return tree
            .layout_rects(bounds)
            .into_iter()
            .filter_map(|(tab_id, r)| {
                let x = (r.x.round().max(0.0) as u32).clamp(content.x, c_right);
                let y = (r.y.round().max(0.0) as u32).clamp(content.y, c_bottom);
                let x2 = ((r.x + r.width).round().max(0.0) as u32).clamp(x, c_right);
                let y2 = ((r.y + r.height).round().max(0.0) as u32).clamp(y, c_bottom);
                let w = x2.saturating_sub(x);
                let h = y2.saturating_sub(y);
                (w > 0 && h > 0).then_some((
                    tab_id,
                    PixelRect {
                        x,
                        y,
                        width: w,
                        height: h,
                    },
                ))
            })
            .collect();
    }
    ws.active_tab_id
        .map(|tab_id| vec![(tab_id, content)])
        .unwrap_or_default()
}

/// Hit-test a logical window coordinate `(x, y)` against a computed [`ChromeLayout`].
#[must_use]
pub fn hit_test_chrome(layout: &ChromeLayout, x: f32, y: f32) -> ChromeHitTarget {
    if !x.is_finite() || !y.is_finite() || x < 0.0 || y < 0.0 {
        return ChromeHitTarget::ChromeBackground;
    }
    for (profile_id, rect) in &layout.profile_switcher_rows {
        if rect.contains(x, y) {
            return ChromeHitTarget::ProfileSwitcherItem(profile_id.clone());
        }
    }
    if let Some(popover) = layout.profile_switcher_popover
        && popover.contains(x, y)
    {
        return ChromeHitTarget::ChromeBackground;
    }
    if layout.new_tab_button.contains(x, y) {
        return ChromeHitTarget::NewTabButton;
    }
    if layout.theme_button.contains(x, y) {
        return ChromeHitTarget::ThemeToggle;
    }
    if layout.settings_button.contains(x, y) {
        return ChromeHitTarget::SettingsButton;
    }
    if layout.home_button.is_some_and(|r| r.contains(x, y)) {
        return ChromeHitTarget::Home;
    }
    if layout.layout_toggle_button.contains(x, y) {
        return ChromeHitTarget::LayoutToggle;
    }
    if layout.profile_button.contains(x, y) {
        return ChromeHitTarget::ProfileButton;
    }
    for (tab_id, rect) in &layout.tab_rects {
        if rect.contains(x, y) {
            return ChromeHitTarget::Tab(*tab_id);
        }
    }
    if layout.omnibox.contains(x, y) {
        return ChromeHitTarget::Omnibox;
    }
    if let Some(banner) = layout.takeover_banner
        && banner.contains(x, y)
    {
        return ChromeHitTarget::TakeoverBanner;
    }
    for (tab, rect) in &layout.devtools_tab_rects {
        if rect.contains(x, y) {
            return ChromeHitTarget::DevToolsTab(*tab);
        }
    }
    if let Some(dock) = layout.devtools_dock
        && dock.contains(x, y)
    {
        return ChromeHitTarget::DevToolsBody;
    }
    for (tab_id, rect) in &layout.panes {
        if rect.contains(x, y) {
            return ChromeHitTarget::ContentPane {
                tab_id: *tab_id,
                local_x: (x - rect.x as f32).max(0.0),
                local_y: (y - rect.y as f32).max(0.0),
            };
        }
    }
    ChromeHitTarget::ChromeBackground
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome_paint::render_browser_frame;
    use crate::error::ShellError;
    use crate::model::SplitAxis;

    fn rects_overlap(a: PixelRect, b: PixelRect) -> bool {
        let a_r = a.x.saturating_add(a.width);
        let a_b = a.y.saturating_add(a.height);
        let b_r = b.x.saturating_add(b.width);
        let b_b = b.y.saturating_add(b.height);
        a.x < b_r && b.x < a_r && a.y < b_b && b.y < a_b
    }

    fn sample_pixel(buf: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y * width + x) * 4) as usize;
        [buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]]
    }

    #[test]
    fn all_sidebar_modes_compute_non_overlapping_regions() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.open_tab("Docs", "https://docs.example.com");

        for mode in [
            SidebarMode::VerticalExpanded,
            SidebarMode::VerticalCompact,
            SidebarMode::TopTabStrip,
            SidebarMode::AutoHide,
        ] {
            state.sidebar_mode = mode;
            let layout = compute_chrome_layout(&state, 1024, 700);
            assert!(!rects_overlap(layout.accent_rail, layout.omnibox));
            assert!(!rects_overlap(layout.accent_rail, layout.content));
            assert!(!rects_overlap(layout.omnibox, layout.content));
            if let Some(sb) = layout.sidebar {
                assert!(!rects_overlap(layout.accent_rail, sb));
                assert!(!rects_overlap(sb, layout.omnibox));
                assert!(!rects_overlap(sb, layout.content));
            }
            for (_, tab_rect) in &layout.tab_rects {
                assert!(!rects_overlap(*tab_rect, layout.omnibox));
                assert!(!rects_overlap(*tab_rect, layout.content));
            }
            if mode == SidebarMode::AutoHide {
                assert!(layout.sidebar.is_none());
                assert!(layout.top_tab_strip.is_none());
                assert!(layout.tab_rects.is_empty());
            } else if mode == SidebarMode::TopTabStrip {
                assert!(layout.sidebar.is_none());
                assert!(layout.top_tab_strip.is_some());
                assert_eq!(layout.accent_rail.width, 0);
                assert_eq!(layout.content.width, 1024);
                assert_eq!(layout.tab_rects.len(), 2);
            } else {
                assert!(layout.sidebar.is_some());
                assert_eq!(layout.tab_rects.len(), 2);
            }
        }
    }

    #[test]
    fn hit_test_chrome_reports_tabs_omnibox_banner_and_pane_local_coords() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        let second = state.open_tab("Second", "https://second.example.com");
        state
            .split_active_tab(SplitAxis::Horizontal, "https://right.example.com")
            .expect("split");
        if let Some(tab) = state
            .active_workspace_mut()
            .and_then(|w| w.tabs.iter_mut().find(|t| t.tab_id == second))
        {
            tab.agent_active = true;
        }

        let layout = compute_chrome_layout(&state, 1000, 600);
        let (tab_id, tab_rect) = layout.tab_rects[0];
        assert_eq!(
            hit_test_chrome(&layout, tab_rect.x as f32 + 2.0, tab_rect.y as f32 + 2.0),
            ChromeHitTarget::Tab(tab_id)
        );
        assert_eq!(
            hit_test_chrome(
                &layout,
                layout.omnibox.x as f32 + 10.0,
                layout.omnibox.y as f32 + 10.0
            ),
            ChromeHitTarget::Omnibox
        );
        let banner = layout.takeover_banner.expect("banner");
        assert_eq!(
            hit_test_chrome(&layout, banner.x as f32 + 5.0, banner.y as f32 + 5.0),
            ChromeHitTarget::TakeoverBanner
        );

        let (pane_id, pane_rect) = layout.panes[1];
        assert_eq!(
            hit_test_chrome(
                &layout,
                pane_rect.x as f32 + 15.0,
                pane_rect.y as f32 + 25.0
            ),
            ChromeHitTarget::ContentPane {
                tab_id: pane_id,
                local_x: 15.0,
                local_y: 25.0,
            }
        );
        assert_eq!(
            hit_test_chrome(&layout, -5.0, 10.0),
            ChromeHitTarget::ChromeBackground
        );
    }

    #[test]
    fn render_browser_frame_paints_accent_banner_web_pane_and_checks_budget() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        if let Some(p) = state.active_profile_mut() {
            p.meta.accent_rgb = [20, 180, 90];
        }
        if let Some(ws) = state.active_workspace_mut()
            && let Some(t) = ws.tabs.first_mut()
        {
            t.agent_active = true;
        }
        state.command_palette.open = true;
        state.find_bar.open = true;

        let pane_w = 64u32;
        let pane_h = 48u32;
        let mut pane = vec![0u8; (pane_w * pane_h * 4) as usize];
        for px in pane.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[200, 40, 220, 255]);
        }

        let (layout, rgba) =
            render_browser_frame(&state, 640, 400, Some((pane_w, pane_h, &pane))).expect("render");
        assert_eq!(sample_pixel(&rgba, 640, 1, 10), [20, 180, 90, 255]);
        let banner = layout.takeover_banner.expect("banner");
        assert_eq!(
            sample_pixel(&rgba, 640, banner.x + 2, banner.y + 2),
            [204, 134, 24, 255]
        );
        assert_eq!(
            sample_pixel(&rgba, 640, layout.content.x + 16, layout.content.y + 16),
            [200, 40, 220, 255]
        );

        let err = render_browser_frame(&state, 20_000, 20_000, None);
        assert!(matches!(err, Err(ShellError::Present(_))));
    }
}
