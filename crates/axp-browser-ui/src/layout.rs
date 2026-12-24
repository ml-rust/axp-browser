//! Pure-Rust window-independent chrome layout and hit-testing.

pub use crate::layout_types::{
    ChromeHitTarget, ChromeLayout, DevToolsTab, LayoutInput, PixelRect, SidebarMode, TabLayoutItem,
};

const SIDEBAR_EXPANDED_WIDTH: u32 = 260;
const SIDEBAR_COMPACT_WIDTH: u32 = 68;
/// Inset in logical CSS pixels around the content canvas on all four sides.
pub const CANVAS_INSET_PX: u32 = 8;

const TOOLBAR_HEIGHT: u32 = 60;
const TAB_STRIP_HEIGHT: u32 = 43;
const MAX_VISIBLE_PROFILE_ROWS: usize = 8;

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

/// Compute non-overlapping chrome and pane rectangles for the given layout input and window size.
#[must_use]
pub fn compute_chrome_layout(input: &LayoutInput, width: u32, height: u32) -> ChromeLayout {
    let rail_w = if input.sidebar_mode == SidebarMode::TopTabStrip {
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

    let SidebarLayout {
        sidebar,
        top_tab_strip,
        tab_rects,
        new_tab_button,
        col_x,
        col_y,
        col_w,
        col_h,
    } = layout_sidebar_and_tabs(input.sidebar_mode, &input.tabs, rail_w, width, height);

    let omnibox_h = TOOLBAR_HEIGHT.min(col_h);
    let omnibox = PixelRect {
        x: col_x,
        y: col_y,
        width: col_w,
        height: omnibox_h,
    };
    let (theme_button, settings_button, layout_toggle_button, profile_button) =
        layout_toolbar_buttons(omnibox);
    let home_button = layout_home_button(input.show_home_button, omnibox, theme_button);
    let (profile_switcher_popover, profile_switcher_rows) =
        layout_profile_switcher(input, profile_button, width, height);

    let after_bar_y = col_y.saturating_add(omnibox_h);
    let after_bar_h = col_h.saturating_sub(omnibox_h);
    let active_agent = input.tabs.iter().any(|t| t.active && t.agent_active);
    let (takeover_banner, next_y, rem_h) =
        layout_takeover_banner(active_agent, col_x, col_w, after_bar_y, after_bar_h);

    let content = PixelRect {
        x: col_x.saturating_add(CANVAS_INSET_PX),
        y: next_y.saturating_add(CANVAS_INSET_PX),
        width: col_w.saturating_sub(CANVAS_INSET_PX.saturating_mul(2)),
        height: rem_h.saturating_sub(CANVAS_INSET_PX.saturating_mul(2)),
    };
    let (devtools_dock, devtools_tab_rects) = layout_devtools_dock(input.devtools_open, content);
    let pane_content = if let Some(dock) = devtools_dock {
        PixelRect {
            x: content.x,
            y: content.y,
            width: content.width,
            height: content.height.saturating_sub(dock.height),
        }
    } else {
        content
    };
    let panes = layout_content_panes(input, pane_content);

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
    open: bool,
    content: PixelRect,
) -> (Option<PixelRect>, Vec<(DevToolsTab, PixelRect)>) {
    if !open || content.width == 0 || content.height == 0 {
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
    let layout_toggle_button = PixelRect {
        x: toggle_x,
        y: btn_y,
        width: toggle_right.saturating_sub(toggle_x),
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
    input: &LayoutInput,
    profile_button: PixelRect,
    window_w: u32,
    window_h: u32,
) -> (Option<PixelRect>, Vec<(String, PixelRect)>) {
    if !input.profile_switcher_open {
        return (None, Vec::new());
    }
    let total = input.profile_rows.len();
    let max_offset = total.saturating_sub(MAX_VISIBLE_PROFILE_ROWS);
    let offset = input.profile_scroll_offset.min(max_offset);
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
    for meta in input.profile_rows.iter().skip(offset).take(visible_count) {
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
    tabs: &[TabLayoutItem],
    rail_w: u32,
    width: u32,
    height: u32,
) -> SidebarLayout {
    let avail_w = width.saturating_sub(rail_w);
    match mode {
        SidebarMode::VerticalExpanded | SidebarMode::VerticalCompact => layout_vertical_sidebar(
            mode == SidebarMode::VerticalExpanded,
            tabs,
            rail_w,
            avail_w,
            height,
        ),
        SidebarMode::TopTabStrip => layout_top_tab_strip(tabs, width, height),
        SidebarMode::AutoHide => SidebarLayout {
            sidebar: None,
            top_tab_strip: None,
            tab_rects: Vec::new(),
            new_tab_button: PixelRect::ZERO,
            col_x: rail_w,
            col_y: 0,
            col_w: avail_w,
            col_h: height,
        },
    }
}

fn layout_vertical_sidebar(
    expanded: bool,
    tabs: &[TabLayoutItem],
    rail_w: u32,
    avail_w: u32,
    height: u32,
) -> SidebarLayout {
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
        PixelRect::ZERO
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

fn layout_top_tab_strip(tabs: &[TabLayoutItem], width: u32, height: u32) -> SidebarLayout {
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
        PixelRect::ZERO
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

fn layout_vertical_tab_pills(
    sidebar: PixelRect,
    tabs: &[TabLayoutItem],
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

fn layout_horizontal_tab_pills(strip: PixelRect, tabs: &[TabLayoutItem]) -> Vec<(u64, PixelRect)> {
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

fn layout_content_panes(input: &LayoutInput, content: PixelRect) -> Vec<(u64, PixelRect)> {
    if content.width == 0 || content.height == 0 {
        return Vec::new();
    }
    if let Some(split) = input.split_panes.as_ref() {
        return split
            .iter()
            .filter(|(_, rect)| rect.is_non_empty())
            .copied()
            .collect();
    }
    input
        .tabs
        .iter()
        .find(|t| t.active)
        .map(|tab| vec![(tab.tab_id, content)])
        .unwrap_or_default()
}

/// Hit-test a logical window coordinate `(x, y)` against a computed [`ChromeLayout`].
#[must_use]
pub fn hit_test_chrome(layout: &ChromeLayout, x: f32, y: f32) -> ChromeHitTarget {
    if !x.is_finite() || !y.is_finite() || x < 0.0 || y < 0.0 {
        return ChromeHitTarget::ChromeBackground;
    }
    if let Some(hit) = hit_test_overlay_and_toolbar(layout, x, y) {
        return hit;
    }
    if let Some(hit) = hit_test_tabs_and_devtools(layout, x, y) {
        return hit;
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

fn hit_test_overlay_and_toolbar(layout: &ChromeLayout, x: f32, y: f32) -> Option<ChromeHitTarget> {
    for (profile_id, rect) in &layout.profile_switcher_rows {
        if rect.contains(x, y) {
            return Some(ChromeHitTarget::ProfileSwitcherItem(profile_id.clone()));
        }
    }
    if layout
        .profile_switcher_popover
        .is_some_and(|r| r.contains(x, y))
    {
        return Some(ChromeHitTarget::ChromeBackground);
    }
    if layout.new_tab_button.contains(x, y) {
        return Some(ChromeHitTarget::NewTabButton);
    }
    if layout.theme_button.contains(x, y) {
        return Some(ChromeHitTarget::ThemeToggle);
    }
    if layout.settings_button.contains(x, y) {
        return Some(ChromeHitTarget::SettingsButton);
    }
    if layout.home_button.is_some_and(|r| r.contains(x, y)) {
        return Some(ChromeHitTarget::Home);
    }
    if layout.layout_toggle_button.contains(x, y) {
        return Some(ChromeHitTarget::LayoutToggle);
    }
    if layout.profile_button.contains(x, y) {
        return Some(ChromeHitTarget::ProfileButton);
    }
    None
}

fn hit_test_tabs_and_devtools(layout: &ChromeLayout, x: f32, y: f32) -> Option<ChromeHitTarget> {
    for (tab_id, rect) in &layout.tab_rects {
        if rect.contains(x, y) {
            return Some(ChromeHitTarget::Tab(*tab_id));
        }
    }
    if layout.omnibox.contains(x, y) {
        return Some(ChromeHitTarget::Omnibox);
    }
    if layout.takeover_banner.is_some_and(|r| r.contains(x, y)) {
        return Some(ChromeHitTarget::TakeoverBanner);
    }
    for (tab, rect) in &layout.devtools_tab_rects {
        if rect.contains(x, y) {
            return Some(ChromeHitTarget::DevToolsTab(*tab));
        }
    }
    if layout.devtools_dock.is_some_and(|r| r.contains(x, y)) {
        return Some(ChromeHitTarget::DevToolsBody);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout_types::ProfileRowInput;

    fn sample_input() -> LayoutInput {
        LayoutInput {
            window_id: 7,
            sidebar_mode: SidebarMode::VerticalExpanded,
            tabs: vec![
                TabLayoutItem {
                    tab_id: 1,
                    title: "Home".to_owned(),
                    url: "https://example.com".to_owned(),
                    active: true,
                    agent_active: true,
                },
                TabLayoutItem {
                    tab_id: 2,
                    title: "Docs".to_owned(),
                    url: "https://docs.example.com".to_owned(),
                    active: false,
                    agent_active: false,
                },
            ],
            show_home_button: true,
            profile_switcher_open: true,
            profile_rows: vec![ProfileRowInput {
                id: "work".to_owned(),
                name: "Work".to_owned(),
            }],
            devtools_open: true,
            devtools_active_tab: DevToolsTab::Network,
            ..LayoutInput::default()
        }
    }

    #[test]
    fn pixel_rect_contains_and_non_finite() {
        let r = PixelRect {
            x: 10,
            y: 20,
            width: 30,
            height: 40,
        };
        assert!(r.contains(10.0, 20.0));
        assert!(r.contains(39.9, 59.9));
        assert!(!r.contains(40.0, 20.0));
        assert!(!r.contains(10.0, 60.0));
        assert!(!r.contains(f32::NAN, 25.0));
        assert!(!r.contains(15.0, f32::INFINITY));
        assert!(!PixelRect::ZERO.contains(0.0, 0.0));
    }

    #[test]
    fn hit_test_chrome_hits_every_interactive_region() {
        let input = sample_input();
        let layout = compute_chrome_layout(&input, 1280, 800);

        let (nx, ny) = layout.new_tab_button.center();
        assert_eq!(
            hit_test_chrome(&layout, nx, ny),
            ChromeHitTarget::NewTabButton
        );

        let (tx, ty) = layout.theme_button.center();
        assert_eq!(
            hit_test_chrome(&layout, tx, ty),
            ChromeHitTarget::ThemeToggle
        );

        let (sx, sy) = layout.settings_button.center();
        assert_eq!(
            hit_test_chrome(&layout, sx, sy),
            ChromeHitTarget::SettingsButton
        );

        let home = layout.home_button.expect("home button visible");
        let (hx, hy) = home.center();
        assert_eq!(hit_test_chrome(&layout, hx, hy), ChromeHitTarget::Home);

        let (lx, ly) = layout.layout_toggle_button.center();
        assert_eq!(
            hit_test_chrome(&layout, lx, ly),
            ChromeHitTarget::LayoutToggle
        );

        let (px, py) = layout.profile_button.center();
        assert_eq!(
            hit_test_chrome(&layout, px, py),
            ChromeHitTarget::ProfileButton
        );

        let (row_id, row_rect) = &layout.profile_switcher_rows[0];
        let (rx, ry) = row_rect.center();
        assert_eq!(
            hit_test_chrome(&layout, rx, ry),
            ChromeHitTarget::ProfileSwitcherItem(row_id.clone())
        );

        let (tab_id, tab_rect) = &layout.tab_rects[0];
        let (tbx, tby) = tab_rect.center();
        assert_eq!(
            hit_test_chrome(&layout, tbx, tby),
            ChromeHitTarget::Tab(*tab_id)
        );

        assert_eq!(
            hit_test_chrome(
                &layout,
                layout.omnibox.x as f32 + 4.0,
                layout.omnibox.y as f32 + 4.0
            ),
            ChromeHitTarget::Omnibox
        );

        let banner = layout.takeover_banner.expect("takeover banner visible");
        let (bx, by) = banner.center();
        assert_eq!(
            hit_test_chrome(&layout, bx, by),
            ChromeHitTarget::TakeoverBanner
        );

        let (dt_tab, dt_rect) = &layout.devtools_tab_rects[0];
        let (dtx, dty) = dt_rect.center();
        assert_eq!(
            hit_test_chrome(&layout, dtx, dty),
            ChromeHitTarget::DevToolsTab(*dt_tab)
        );

        let dock = layout.devtools_dock.expect("devtools dock visible");
        assert_eq!(
            hit_test_chrome(
                &layout,
                dock.x as f32 + 12.0,
                dock.y as f32 + dock.height as f32 - 8.0
            ),
            ChromeHitTarget::DevToolsBody
        );

        let (pane_id, pane_rect) = &layout.panes[0];
        assert_eq!(
            hit_test_chrome(&layout, pane_rect.x as f32 + 5.0, pane_rect.y as f32 + 5.0),
            ChromeHitTarget::ContentPane {
                tab_id: *pane_id,
                local_x: 5.0,
                local_y: 5.0,
            }
        );

        assert_eq!(
            hit_test_chrome(&layout, -1.0, 0.0),
            ChromeHitTarget::ChromeBackground
        );
    }

    #[test]
    fn canvas_inset_applied_on_all_four_sides() {
        let input = LayoutInput {
            window_id: 1,
            sidebar_mode: SidebarMode::VerticalExpanded,
            tabs: vec![TabLayoutItem {
                tab_id: 1,
                title: "Home".to_owned(),
                url: "https://example.com".to_owned(),
                active: true,
                agent_active: false,
            }],
            ..LayoutInput::default()
        };
        let layout = compute_chrome_layout(&input, 1280, 800);
        let sidebar = layout.sidebar.expect("sidebar present");
        let col_x = sidebar.x + sidebar.width;
        let col_w = 1280 - col_x;
        let next_y = layout.omnibox.y + layout.omnibox.height;
        let rem_h = 800 - next_y;

        assert_eq!(CANVAS_INSET_PX, 8);
        assert_eq!(layout.content.x, col_x + CANVAS_INSET_PX);
        assert_eq!(layout.content.y, next_y + CANVAS_INSET_PX);
        assert_eq!(layout.content.width, col_w - CANVAS_INSET_PX * 2);
        assert_eq!(layout.content.height, rem_h - CANVAS_INSET_PX * 2);
    }

    #[test]
    fn devtools_dock_does_not_overlap_content_pane_and_controls_clean() {
        let input = sample_input();
        let layout = compute_chrome_layout(&input, 1280, 800);
        let dock = layout.devtools_dock.expect("devtools dock present");
        let (_, pane) = layout.panes[0];
        assert!(
            pane.y + pane.height <= dock.y,
            "pane bottom {} exceeds dock top {}",
            pane.y + pane.height,
            dock.y
        );
        let controls = crate::controls::build_chrome_control_tree(&layout, &input);
        assert!(
            controls.sibling_overlaps().is_empty(),
            "unexpected overlaps: {:?}",
            controls.sibling_overlaps()
        );
    }

    #[test]
    fn tiny_window_10x10_does_not_underflow_or_panic() {
        let input = sample_input();
        let layout = compute_chrome_layout(&input, 10, 10);
        assert_eq!(layout.content.width, 0);
        assert_eq!(layout.content.height, 0);
        assert!(layout.devtools_dock.is_none());
        assert!(layout.panes.is_empty());
    }
}
