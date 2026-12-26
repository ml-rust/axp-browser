//! Computed toolbar, sidebar dock, and tab-close rectangles aligned with painted chrome.

use crate::layout::{SIDEBAR_RAIL_PX, TOOLBAR_HEIGHT_PX};
use crate::layout_sidebar::{sidebar_foot_rect, sidebar_space_switcher_rect};
use crate::layout_types::{ChromeLayout, PixelRect};

const TOOLBAR_NAV_GROUP_W: u32 = 108;
const TOOLBAR_NAV_WITH_HOME_W: u32 = 142;
const TOOLBAR_RIGHT_GROUP_W: u32 = 112;
const TOOLBAR_RIGHT_WITH_TOGGLE_W: u32 = 146;
const TOOLBAR_BTN_BOX_PX: u32 = 32;
const TAB_CLOSE_BTN_PX: u32 = 20;
const TAB_CLOSE_MIN_TAB_W: u32 = 72;

/// Logical-pixel rectangles for all painted toolbar and sidebar chrome controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChromeToolbarRects {
    /// Toolbar Back button rectangle, when the navigation group is visible.
    pub back: Option<PixelRect>,
    /// Toolbar Forward button rectangle, when the navigation group is visible.
    pub forward: Option<PixelRect>,
    /// Toolbar Reload button rectangle, when the navigation group is visible.
    pub reload: Option<PixelRect>,
    /// Optional toolbar Home button rectangle, positioned in the left navigation group.
    pub home: Option<PixelRect>,
    /// Omnibox leading site identity / security button rectangle.
    pub site_identity: Option<PixelRect>,
    /// Omnibox trailing bookmark star button rectangle.
    pub bookmark_star: Option<PixelRect>,
    /// Toolbar right-group split-pane toggle button rectangle.
    pub split_pane: Option<PixelRect>,
    /// Toolbar right-group extensions button rectangle.
    pub extensions: Option<PixelRect>,
    /// Toolbar right-group browser overflow menu button rectangle.
    pub app_menu: Option<PixelRect>,
    /// Sidebar collapse/expand toggle button rectangle (header or top-bar fallback).
    pub sidebar_toggle: Option<PixelRect>,
    /// Sidebar space switcher pill rectangle.
    pub space_switcher: Option<PixelRect>,
    /// Sidebar footer overview / home dock button rectangle.
    pub dock_overview: Option<PixelRect>,
    /// Sidebar footer bookmarks dock button rectangle.
    pub dock_bookmarks: Option<PixelRect>,
    /// Sidebar footer downloads dock button rectangle.
    pub dock_downloads: Option<PixelRect>,
    /// Sidebar footer settings dock button rectangle.
    pub dock_settings: Option<PixelRect>,
    /// Inner omnibox text-input rectangle excluding nav, identity, bookmark, and right buttons.
    pub omnibox_input: PixelRect,
}

pub(crate) fn centered_btn_rect(cx: u32, cy: u32, size: u32) -> PixelRect {
    let half = size / 2;
    PixelRect {
        x: cx.saturating_sub(half),
        y: cy.saturating_sub(half),
        width: size,
        height: size,
    }
}

/// Compute the sidebar header toggle button rectangle for a vertical sidebar.
pub(crate) fn sidebar_header_toggle_rect(sidebar: PixelRect) -> Option<PixelRect> {
    if sidebar.height < TOOLBAR_HEIGHT_PX || sidebar.width == 0 {
        return None;
    }
    let expanded = sidebar.width > SIDEBAR_RAIL_PX;
    let header_cy = sidebar.y.saturating_add(TOOLBAR_HEIGHT_PX / 2);
    let cx = if expanded {
        sidebar.x.saturating_add(sidebar.width.saturating_sub(24))
    } else {
        sidebar.x.saturating_add(sidebar.width / 2)
    };
    Some(centered_btn_rect(cx, header_cy, TOOLBAR_BTN_BOX_PX))
}

/// Split the sidebar footer bar into the 4 dock button slots
/// (`overview`, `bookmarks`, `downloads`, `settings`).
pub(crate) fn sidebar_dock_slots(sidebar: PixelRect, window_w: u32) -> Option<[PixelRect; 4]> {
    let expanded = sidebar.width > SIDEBAR_RAIL_PX;
    let foot = sidebar_foot_rect(sidebar, expanded, window_w)?;
    if expanded {
        let w = (foot.width / 4).max(1);
        Some([
            PixelRect {
                x: foot.x,
                y: foot.y,
                width: w,
                height: foot.height,
            },
            PixelRect {
                x: foot.x.saturating_add(w),
                y: foot.y,
                width: w,
                height: foot.height,
            },
            PixelRect {
                x: foot.x.saturating_add(w.saturating_mul(2)),
                y: foot.y,
                width: w,
                height: foot.height,
            },
            PixelRect {
                x: foot.x.saturating_add(w.saturating_mul(3)),
                y: foot.y,
                width: foot.width.saturating_sub(w.saturating_mul(3)),
                height: foot.height,
            },
        ])
    } else {
        let y0 = foot.y.saturating_add(6);
        let usable = foot.height.saturating_sub(8);
        let h = (usable / 4).max(1);
        Some([
            PixelRect {
                x: foot.x,
                y: y0,
                width: foot.width,
                height: h,
            },
            PixelRect {
                x: foot.x,
                y: y0.saturating_add(h),
                width: foot.width,
                height: h,
            },
            PixelRect {
                x: foot.x,
                y: y0.saturating_add(h.saturating_mul(2)),
                width: foot.width,
                height: h,
            },
            PixelRect {
                x: foot.x,
                y: y0.saturating_add(h.saturating_mul(3)),
                width: foot.width,
                height: usable.saturating_sub(h.saturating_mul(3)),
            },
        ])
    }
}

/// Compute the optional toolbar Home button rectangle in the left navigation group.
pub(crate) fn toolbar_home_button_rect(
    show_home_button: bool,
    bar: PixelRect,
) -> Option<PixelRect> {
    if !show_home_button || bar.width < 440 || bar.height == 0 {
        return None;
    }
    let cy = bar.y.saturating_add(bar.height / 2);
    Some(centered_btn_rect(
        bar.x.saturating_add(126),
        cy,
        TOOLBAR_BTN_BOX_PX,
    ))
}

/// Compute the per-tab close (`×`) button rectangle when the tab pill is wide enough.
#[must_use]
pub fn tab_close_button_rect(tab_rect: PixelRect) -> Option<PixelRect> {
    if tab_rect.width < TAB_CLOSE_MIN_TAB_W || tab_rect.height < TAB_CLOSE_BTN_PX {
        return None;
    }
    Some(PixelRect {
        x: tab_rect
            .x
            .saturating_add(tab_rect.width)
            .saturating_sub(TAB_CLOSE_BTN_PX.saturating_add(4)),
        y: tab_rect
            .y
            .saturating_add(tab_rect.height.saturating_sub(TAB_CLOSE_BTN_PX) / 2),
        width: TAB_CLOSE_BTN_PX,
        height: TAB_CLOSE_BTN_PX,
    })
}

/// Compute all painted toolbar and sidebar control rectangles for `layout`.
#[must_use]
pub fn chrome_toolbar_rects(layout: &ChromeLayout, show_home_button: bool) -> ChromeToolbarRects {
    let mut rects = ChromeToolbarRects::default();
    fill_top_bar_rects(layout, show_home_button, &mut rects);
    fill_sidebar_rects(layout, &mut rects);
    rects
}

fn fill_top_bar_rects(
    layout: &ChromeLayout,
    show_home_button: bool,
    rects: &mut ChromeToolbarRects,
) {
    let bar = layout.omnibox;
    if !bar.is_non_empty() {
        return;
    }
    let pad_x = 12u32.min(bar.width / 4);
    let pad_y = 10u32.min(bar.height / 4);
    let cy = bar.y.saturating_add(bar.height / 2);
    let show_nav = bar.width >= 420;
    let home = layout
        .home_button
        .or_else(|| toolbar_home_button_rect(show_home_button, bar));
    let nav_offset = if show_nav {
        rects.back = Some(centered_btn_rect(
            bar.x.saturating_add(24),
            cy,
            TOOLBAR_BTN_BOX_PX,
        ));
        rects.forward = Some(centered_btn_rect(
            bar.x.saturating_add(58),
            cy,
            TOOLBAR_BTN_BOX_PX,
        ));
        rects.reload = Some(centered_btn_rect(
            bar.x.saturating_add(92),
            cy,
            TOOLBAR_BTN_BOX_PX,
        ));
        rects.home = home;
        if home.is_some() {
            TOOLBAR_NAV_WITH_HOME_W
        } else {
            TOOLBAR_NAV_GROUP_W
        }
    } else {
        0
    };

    let show_top_profile = layout.sidebar.is_none() && layout.profile_button.is_non_empty();
    let right_anchor = if show_top_profile {
        layout.profile_button.x.saturating_sub(8)
    } else {
        bar.x.saturating_add(bar.width).saturating_sub(pad_x)
    };
    let has_top_toggle = layout.sidebar.is_none() && layout.layout_toggle_button.is_non_empty();
    let right_reserved = if bar.width >= 320 {
        rects.split_pane = Some(centered_btn_rect(
            right_anchor.saturating_sub(86),
            cy,
            TOOLBAR_BTN_BOX_PX,
        ));
        rects.extensions = Some(centered_btn_rect(
            right_anchor.saturating_sub(52),
            cy,
            TOOLBAR_BTN_BOX_PX,
        ));
        rects.app_menu = Some(centered_btn_rect(
            right_anchor.saturating_sub(18),
            cy,
            TOOLBAR_BTN_BOX_PX,
        ));
        if has_top_toggle {
            TOOLBAR_RIGHT_WITH_TOGGLE_W
        } else {
            TOOLBAR_RIGHT_GROUP_W
        }
    } else if has_top_toggle {
        layout.layout_toggle_button.width.saturating_add(8)
    } else {
        0
    };

    let box_x = bar.x.saturating_add(pad_x).saturating_add(nav_offset);
    let mut right_limit = right_anchor.saturating_sub(right_reserved).max(box_x);
    if has_top_toggle && layout.layout_toggle_button.x > box_x {
        right_limit = right_limit.min(layout.layout_toggle_button.x.saturating_sub(4));
    }
    fill_omnibox_pill_rects(
        box_x,
        bar.y.saturating_add(pad_y),
        right_limit.saturating_sub(box_x),
        bar.height.saturating_sub(pad_y.saturating_mul(2)),
        rects,
    );
}

fn fill_omnibox_pill_rects(
    box_x: u32,
    box_y: u32,
    box_w: u32,
    box_h: u32,
    rects: &mut ChromeToolbarRects,
) {
    let mut input_left = box_x;
    let mut input_right = box_x.saturating_add(box_w);
    if box_w >= 32 && box_h > 0 {
        rects.site_identity = Some(PixelRect {
            x: box_x,
            y: box_y,
            width: 32,
            height: box_h,
        });
        input_left = box_x.saturating_add(32);
    }
    if box_w >= 64 && box_h > 0 {
        let star_x = box_x.saturating_add(box_w).saturating_sub(32);
        rects.bookmark_star = Some(PixelRect {
            x: star_x,
            y: box_y,
            width: 32,
            height: box_h,
        });
        input_right = star_x;
    }
    rects.omnibox_input = PixelRect {
        x: input_left,
        y: box_y,
        width: input_right.saturating_sub(input_left),
        height: box_h,
    };
}

fn fill_sidebar_rects(layout: &ChromeLayout, rects: &mut ChromeToolbarRects) {
    let Some(sb) = layout.sidebar else {
        if layout.layout_toggle_button.is_non_empty() {
            rects.sidebar_toggle = Some(layout.layout_toggle_button);
        }
        return;
    };
    rects.sidebar_toggle = sidebar_header_toggle_rect(sb);
    rects.space_switcher = sidebar_space_switcher_rect(sb, layout.window_w);
    if let Some(slots) = sidebar_dock_slots(sb, layout.window_w) {
        rects.dock_overview = Some(slots[0]);
        rects.dock_bookmarks = Some(slots[1]);
        rects.dock_downloads = Some(slots[2]);
        rects.dock_settings = Some(slots[3]);
    }
}
