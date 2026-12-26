//! Pure-Rust window-independent chrome layout and hit-testing.

use crate::layout_sidebar::{SidebarLayout, layout_sidebar_and_tabs};
use crate::layout_toolbar::{
    centered_btn_rect, chrome_toolbar_rects, sidebar_dock_slots, sidebar_header_toggle_rect,
    toolbar_home_button_rect,
};
pub use crate::layout_types::{
    ChromeHitTarget, ChromeLayout, DevToolsTab, LayoutInput, PixelRect, SidebarMode,
};

/// Expanded vertical sidebar width in logical CSS pixels on wide windows (`> 1050px`).
pub const SIDEBAR_WIDE_PX: u32 = 232;
/// Expanded vertical sidebar width in logical CSS pixels on medium windows (`<= 1050px`).
pub const SIDEBAR_NARROW_PX: u32 = 195;
/// Viewport width threshold (inclusive) at which the expanded sidebar narrows to [`SIDEBAR_NARROW_PX`].
pub const SIDEBAR_BREAKPOINT_NARROW_PX: u32 = 1050;
/// Collapsed icon-rail sidebar width in logical CSS pixels.
pub const SIDEBAR_RAIL_PX: u32 = 60;
/// Top toolbar and sidebar header row height in logical CSS pixels.
pub const TOOLBAR_HEIGHT_PX: u32 = 56;
/// Viewport inset in logical CSS pixels on left, right, and bottom (`margin: 0 8px 8px`).
pub const CANVAS_INSET_PX: u32 = 8;

const MAX_VISIBLE_PROFILE_ROWS: usize = 8;

const ACCENT_RAIL_W: u32 = 0;
const TAKEOVER_BANNER_H: u32 = 40;
const TOOLBAR_BTN_GAP: u32 = 8;
const TOOLBAR_BTN_PAD_X: u32 = 12;
const TOOLBAR_OVERFLOW_THRESHOLD_PX: u32 = 440;
const ICON_BTN_W: u32 = 32;
const SPLIT_HANDLE_W: u32 = 8;
const PROFILE_BUTTON_W: u32 = 148;
const PROFILE_POPOVER_W: u32 = 240;
const PROFILE_SEARCH_H: u32 = 34;
const PROFILE_ROW_H: u32 = 34;
const PROFILE_FOOTER_H: u32 = 26;

/// Compute the overflow menu button rectangle when the toolbar is narrow (`< 440px`)
/// and one or more toolbar buttons are hidden.
#[must_use]
pub fn toolbar_overflow_button_rect(
    layout: &ChromeLayout,
    show_home_button: bool,
) -> Option<PixelRect> {
    if layout.omnibox.width >= TOOLBAR_OVERFLOW_THRESHOLD_PX || layout.omnibox.width == 0 {
        return None;
    }
    let home_hidden = show_home_button && layout.home_button.is_none();
    let theme_hidden = !layout.theme_button.is_non_empty();
    let settings_hidden = !layout.settings_button.is_non_empty();
    if !home_hidden && !theme_hidden && !settings_hidden {
        return None;
    }
    let mut anchor_x = layout.omnibox.x.saturating_add(layout.omnibox.width);
    for btn in [
        layout.home_button,
        layout
            .theme_button
            .is_non_empty()
            .then_some(layout.theme_button),
        layout
            .settings_button
            .is_non_empty()
            .then_some(layout.settings_button),
        layout
            .layout_toggle_button
            .is_non_empty()
            .then_some(layout.layout_toggle_button),
        (layout.sidebar.is_none() && layout.profile_button.is_non_empty())
            .then_some(layout.profile_button),
    ]
    .into_iter()
    .flatten()
    {
        if btn.x < anchor_x {
            anchor_x = btn.x;
        }
    }
    let gap = 6u32;
    let right = anchor_x.saturating_sub(gap);
    let avail = right.saturating_sub(layout.omnibox.x);
    let width = ICON_BTN_W.min(avail);
    if width == 0 {
        return None;
    }
    let btn_y = if layout.layout_toggle_button.is_non_empty() {
        layout.layout_toggle_button.y
    } else {
        layout
            .omnibox
            .y
            .saturating_add(11u32.min(layout.omnibox.height / 4))
    };
    let btn_h = if layout.layout_toggle_button.is_non_empty() {
        layout.layout_toggle_button.height
    } else {
        layout
            .omnibox
            .height
            .saturating_sub(22u32.min(layout.omnibox.height / 2))
    };
    Some(PixelRect {
        x: right.saturating_sub(width),
        y: btn_y,
        width,
        height: btn_h,
    })
}

/// Compute the effective omnibox text-field bounds trimmed between the left navigation
/// controls (plus site identity) and the right-side toolbar buttons (plus bookmark star).
#[must_use]
pub fn omnibox_input_rect(layout: &ChromeLayout, show_home_button: bool) -> PixelRect {
    let rects = chrome_toolbar_rects(layout, show_home_button);
    if rects.omnibox_input.is_non_empty() {
        return rects.omnibox_input;
    }
    let mut left = layout.omnibox.x;
    let mut right = layout.omnibox.x.saturating_add(layout.omnibox.width);
    if let Some(home) = layout.home_button {
        left = left.max(home.x.saturating_add(home.width));
    }
    let overflow = toolbar_overflow_button_rect(layout, show_home_button);
    let right_buttons = [
        overflow,
        (layout.sidebar.is_none() && layout.layout_toggle_button.is_non_empty())
            .then_some(layout.layout_toggle_button),
        (layout.sidebar.is_none() && layout.profile_button.is_non_empty())
            .then_some(layout.profile_button),
    ];
    for btn in right_buttons.into_iter().flatten() {
        if btn.x > left && btn.x < right {
            right = btn.x;
        }
    }
    PixelRect {
        x: left,
        y: layout.omnibox.y,
        width: right.saturating_sub(left),
        height: layout.omnibox.height,
    }
}

/// Compute the draggable 8px split handle rectangle between the first two adjacent panes.
#[must_use]
pub fn split_handle_rect(panes: &[(u64, PixelRect)]) -> Option<PixelRect> {
    if panes.len() < 2 {
        return None;
    }
    let (_, first) = panes[0];
    let (_, second) = panes[1];
    let first_right = first.x.saturating_add(first.width);
    if second.x < first_right {
        return None;
    }
    let gap = second.x.saturating_sub(first_right);
    let handle_w = SPLIT_HANDLE_W.min(gap.max(SPLIT_HANDLE_W));
    let x = if gap >= SPLIT_HANDLE_W {
        first_right.saturating_add((gap - SPLIT_HANDLE_W) / 2)
    } else {
        first_right.saturating_sub(SPLIT_HANDLE_W / 2)
    };
    Some(PixelRect {
        x,
        y: first.y.min(second.y),
        width: handle_w,
        height: first.height.max(second.height),
    })
}

/// Compute non-overlapping chrome and pane rectangles for the given layout input and window size.
#[must_use]
pub fn compute_chrome_layout(input: &LayoutInput, width: u32, height: u32) -> ChromeLayout {
    let rail_w = ACCENT_RAIL_W;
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
        profile_button: sidebar_profile_button,
        col_x,
        col_y,
        col_w,
        col_h,
    } = layout_sidebar_and_tabs(input.sidebar_mode, &input.tabs, rail_w, width, height);

    let omnibox_h = TOOLBAR_HEIGHT_PX.min(col_h);
    let omnibox = PixelRect {
        x: col_x,
        y: col_y,
        width: col_w,
        height: omnibox_h,
    };
    let reserve_toolbar_profile = sidebar_profile_button.is_none();
    let (theme_button, settings_button, layout_toggle_button, toolbar_profile_button) =
        layout_toolbar_buttons(omnibox, sidebar, width, reserve_toolbar_profile);
    let profile_button = sidebar_profile_button.unwrap_or(toolbar_profile_button);
    let anchor_above = sidebar_profile_button.is_some();
    let home_button = toolbar_home_button_rect(input.show_home_button, omnibox);
    let (profile_switcher_popover, profile_switcher_rows) =
        layout_profile_switcher(input, profile_button, anchor_above, width, height);

    let after_bar_y = col_y.saturating_add(omnibox_h);
    let after_bar_h = col_h.saturating_sub(omnibox_h);
    let active_agent = input.tabs.iter().any(|t| t.active && t.agent_active);
    let (takeover_banner, next_y, rem_h) =
        layout_takeover_banner(active_agent, col_x, col_w, after_bar_y, after_bar_h);

    // Match browser.css `.viewport { margin: 0 8px 8px; }`: 0px top directly below the 56px toolbar.
    let content = PixelRect {
        x: col_x.saturating_add(CANVAS_INSET_PX),
        y: next_y,
        width: col_w.saturating_sub(CANVAS_INSET_PX.saturating_mul(2)),
        height: rem_h.saturating_sub(CANVAS_INSET_PX),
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
    let h = 204u32.min(content.height / 2).max(28.min(content.height));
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

fn layout_toolbar_buttons(
    omnibox: PixelRect,
    sidebar: Option<PixelRect>,
    window_w: u32,
    include_profile_button: bool,
) -> (PixelRect, PixelRect, PixelRect, PixelRect) {
    let pad_y = 11u32.min(omnibox.height / 4);
    let btn_h = omnibox.height.saturating_sub(pad_y.saturating_mul(2));
    let btn_y = omnibox.y.saturating_add(pad_y);
    let cy = omnibox.y.saturating_add(omnibox.height / 2);
    let right_edge = omnibox
        .x
        .saturating_add(omnibox.width)
        .saturating_sub(TOOLBAR_BTN_PAD_X.min(omnibox.width / 4));

    let (profile_button, right_anchor) = if include_profile_button {
        let max_profile_w = omnibox.width / 3;
        let profile_w = PROFILE_BUTTON_W.min(max_profile_w);
        let profile_x = right_edge.saturating_sub(profile_w);
        (
            PixelRect {
                x: profile_x,
                y: btn_y,
                width: profile_w,
                height: btn_h,
            },
            profile_x.saturating_sub(TOOLBAR_BTN_GAP),
        )
    } else {
        (PixelRect::ZERO, right_edge)
    };

    // Unpainted legacy toolbar rects are kept empty in the top bar so they never overlap
    // the right half of `layout.omnibox`. In vertical sidebar modes, `layout_toggle_button`
    // and `settings_button` align 1:1 with the real sidebar header toggle and dock settings.
    let theme_button = PixelRect::ZERO;
    let settings_button = sidebar
        .and_then(|sb| sidebar_dock_slots(sb, window_w))
        .map_or(PixelRect::ZERO, |slots| slots[3]);
    let layout_toggle_button = if let Some(sb) = sidebar {
        sidebar_header_toggle_rect(sb).unwrap_or(PixelRect::ZERO)
    } else if omnibox.width >= 320 && right_anchor >= omnibox.x.saturating_add(136) {
        centered_btn_rect(right_anchor.saturating_sub(120), cy, ICON_BTN_W)
    } else {
        let toggle_w = ICON_BTN_W.min(right_anchor.saturating_sub(omnibox.x));
        PixelRect {
            x: right_anchor.saturating_sub(toggle_w),
            y: btn_y,
            width: toggle_w,
            height: btn_h,
        }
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
    anchor_above: bool,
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
    let rows_h = u32::try_from(visible_count)
        .unwrap_or(0)
        .saturating_mul(PROFILE_ROW_H);
    let footer_h = if has_footer { PROFILE_FOOTER_H } else { 0 };
    let desired_h = PROFILE_SEARCH_H
        .saturating_add(rows_h)
        .saturating_add(footer_h)
        .saturating_add(8);

    let (pop_x, pop_y, pop_h) = if anchor_above {
        let px = profile_button.x.min(window_w.saturating_sub(pop_w));
        let bottom = profile_button.y.saturating_sub(6);
        let h = desired_h.min(bottom);
        (px, bottom.saturating_sub(h), h)
    } else {
        let btn_right = profile_button.x.saturating_add(profile_button.width);
        let px = btn_right
            .saturating_sub(pop_w)
            .min(window_w.saturating_sub(pop_w));
        let py = profile_button
            .y
            .saturating_add(profile_button.height)
            .saturating_add(6)
            .min(window_h);
        let h = desired_h.min(window_h.saturating_sub(py));
        (px, py, h)
    };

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

fn layout_content_panes(input: &LayoutInput, content: PixelRect) -> Vec<(u64, PixelRect)> {
    if content.width == 0 || content.height == 0 {
        return Vec::new();
    }
    if let Some(split) = input.split_panes.as_ref() {
        let max_x = content.x.saturating_add(content.width);
        let max_y = content.y.saturating_add(content.height);
        return split
            .iter()
            .filter_map(|(tab_id, rect)| {
                let x = rect.x.max(content.x);
                let y = rect.y.max(content.y);
                let right = rect.x.saturating_add(rect.width).min(max_x);
                let bottom = rect.y.saturating_add(rect.height).min(max_y);
                let clamped = PixelRect {
                    x,
                    y,
                    width: right.saturating_sub(x),
                    height: bottom.saturating_sub(y),
                };
                clamped.is_non_empty().then_some((*tab_id, clamped))
            })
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
    use crate::layout_sidebar::{sidebar_foot_rect, sidebar_space_switcher_rect};
    use crate::layout_types::{ProfileRowInput, TabLayoutItem};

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

        assert!(!layout.theme_button.is_non_empty());

        // Settings button lives in the sidebar footer dock, which is covered while the
        // upward-anchored profile switcher overlay is open; verify hit-testing when closed.
        let mut closed_input = input.clone();
        closed_input.profile_switcher_open = false;
        let closed_layout = compute_chrome_layout(&closed_input, 1280, 800);
        let (sx, sy) = closed_layout.settings_button.center();
        assert_eq!(
            hit_test_chrome(&closed_layout, sx, sy),
            ChromeHitTarget::SettingsButton
        );

        let home = layout.home_button.expect("home button visible");
        let (hx, hy) = home.center();
        assert_eq!(hit_test_chrome(&layout, hx, hy), ChromeHitTarget::Home);
        assert!(
            home.x.saturating_add(home.width) < layout.omnibox.x + layout.omnibox.width / 2,
            "home button should sit in the left nav group, not over the right half of omnibox"
        );

        let (lx, ly) = layout.layout_toggle_button.center();
        assert_eq!(
            hit_test_chrome(&layout, lx, ly),
            ChromeHitTarget::LayoutToggle
        );
        let right_half_x = layout.omnibox.x as f32 + layout.omnibox.width as f32 * 0.65;
        let omnibox_cy = layout.omnibox.y as f32 + layout.omnibox.height as f32 * 0.5;
        assert_eq!(
            hit_test_chrome(&layout, right_half_x, omnibox_cy),
            ChromeHitTarget::Omnibox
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
    fn viewport_inset_matches_browser_css() {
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

        assert_eq!(SIDEBAR_WIDE_PX, 232);
        assert_eq!(SIDEBAR_NARROW_PX, 195);
        assert_eq!(SIDEBAR_RAIL_PX, 60);
        assert_eq!(TOOLBAR_HEIGHT_PX, 56);
        assert_eq!(CANVAS_INSET_PX, 8);

        assert_eq!(sidebar.width, SIDEBAR_WIDE_PX);
        assert_eq!(layout.omnibox.height, TOOLBAR_HEIGHT_PX);
        assert_eq!(layout.content.x, col_x + CANVAS_INSET_PX);
        assert_eq!(layout.content.y, next_y);
        assert_eq!(layout.content.width, col_w - CANVAS_INSET_PX * 2);
        assert_eq!(layout.content.height, rem_h - CANVAS_INSET_PX);

        // Single profile switcher sits at the bottom of the sidebar below foot bar and space switcher.
        let space = sidebar_space_switcher_rect(sidebar, 1280).expect("space switcher");
        let foot = sidebar_foot_rect(sidebar, true, 1280).expect("foot bar");
        assert_eq!(space.y, TOOLBAR_HEIGHT_PX);
        assert!(layout.profile_button.x >= sidebar.x);
        assert!(layout.profile_button.x + layout.profile_button.width <= sidebar.x + sidebar.width);
        assert!(foot.y + foot.height <= layout.profile_button.y);

        // Narrow breakpoint <= 1050 narrows sidebar to 195px.
        let narrow = compute_chrome_layout(&input, 1024, 768);
        assert_eq!(
            narrow.sidebar.expect("narrow sidebar").width,
            SIDEBAR_NARROW_PX
        );

        // Compact rail uses 60px width.
        let mut rail_input = input;
        rail_input.sidebar_mode = SidebarMode::VerticalCompact;
        let rail = compute_chrome_layout(&rail_input, 1280, 800);
        assert_eq!(rail.sidebar.expect("rail sidebar").width, SIDEBAR_RAIL_PX);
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
